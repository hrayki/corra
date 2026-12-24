use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use corra_proto::{ServerOffers, ServerPlan, ServerRegion};
use reqwest::Method;
use serde_json::{Value, json};

use crate::hub::Hub;
use crate::providers::http::{Api, status_of};

pub const DIGITALOCEAN_KEY: &str = "digitalocean.token";
pub const HETZNER_KEY: &str = "hetzner.token";
const TAG: &str = "corra";
const LEAST_MEMORY_GB: f64 = 2.0;
const LEAST_DISK_GB: u32 = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    Digitalocean,
    Hetzner,
}

pub struct Order {
    pub name: String,
    pub region: String,
    pub plan: String,
    pub boot: String,
}

impl Host {
    pub const ALL: [Host; 2] = [Host::Digitalocean, Host::Hetzner];

    pub fn parse(s: &str) -> Result<Host> {
        Host::ALL
            .into_iter()
            .find(|h| h.id() == s)
            .ok_or_else(|| anyhow!("Corra can't rent servers from {s}"))
    }

    pub fn id(self) -> &'static str {
        match self {
            Host::Digitalocean => "digitalocean",
            Host::Hetzner => "hetzner",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Host::Digitalocean => "DigitalOcean",
            Host::Hetzner => "Hetzner",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Host::Digitalocean => DIGITALOCEAN_KEY,
            Host::Hetzner => HETZNER_KEY,
        }
    }

    fn api(self) -> Api {
        Api::new(self.label(), Duration::from_secs(2))
    }

    async fn call(
        self,
        hub: &Hub,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        let key =
            hub.secrets().get(self.key()).await?.ok_or_else(|| {
                anyhow!("add a {} key under Settings › Accounts first", self.label())
            })?;
        self.call_with(hub, key.trim(), method, path, body).await
    }

    async fn call_with(
        self,
        hub: &Hub,
        key: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        let url = format!("{}{path}", hub.rent_api(self));
        self.api()
            .call(hub.provider_http(), |c| {
                let req = c.request(method.clone(), &url).bearer_auth(key);
                match &body {
                    Some(b) => req.json(b),
                    None => req,
                }
            })
            .await
    }

    pub async fn verify(self, hub: &Hub, key: &str) -> Result<()> {
        let path = match self {
            Host::Digitalocean => "/sizes?per_page=1",
            Host::Hetzner => "/locations",
        };
        match self.call_with(hub, key, Method::GET, path, None).await {
            Ok(_) => Ok(()),
            Err(e) if matches!(status_of(&e), Some(401 | 403)) => bail!(
                "{} didn't accept this key. Copy it again, or make a new one that may read and write servers.",
                self.label()
            ),
            Err(e) => bail!(
                "Corra couldn't check this key with {}, so it isn't saved: {e:#}",
                self.label()
            ),
        }
    }

    pub async fn offers(self, hub: &Hub) -> Result<ServerOffers> {
        let mut offers = match self {
            Host::Digitalocean => digitalocean_offers(
                &self
                    .call(hub, Method::GET, "/regions?per_page=200", None)
                    .await?,
                &self
                    .call(hub, Method::GET, "/sizes?per_page=200", None)
                    .await?,
            ),
            Host::Hetzner => hetzner_offers(
                &self.call(hub, Method::GET, "/locations", None).await?,
                &self
                    .call(hub, Method::GET, "/server_types?per_page=50", None)
                    .await?,
            ),
        };
        offers.plans.retain(|p| {
            p.memory_gb >= LEAST_MEMORY_GB && p.disk_gb >= LEAST_DISK_GB && !p.regions.is_empty()
        });
        offers
            .plans
            .sort_by(|a, b| a.monthly.total_cmp(&b.monthly).then(a.id.cmp(&b.id)));
        offers
            .regions
            .retain(|r| offers.plans.iter().any(|p| p.regions.contains(&r.id)));
        Ok(offers)
    }

    fn keys_path(self) -> &'static str {
        match self {
            Host::Digitalocean => "/account/keys",
            Host::Hetzner => "/ssh_keys",
        }
    }

    async fn saved_keys(self, hub: &Hub) -> Result<Vec<Value>> {
        let path = format!("{}?per_page=50", self.keys_path());
        let saved = self.call(hub, Method::GET, &path, None).await?;
        Ok(list(&saved, "ssh_keys")
            .iter()
            .map(|k| k["id"].clone())
            .collect())
    }

    async fn placeholder_key(self, hub: &Hub) -> Result<Value> {
        let body = json!({ "name": "corra-placeholder", "public_key": key_nobody_holds() });
        let made = self
            .call(hub, Method::POST, self.keys_path(), Some(body))
            .await?;
        Ok(made["ssh_key"]["id"].clone())
    }

    pub async fn rent(self, hub: &Hub, order: &Order) -> Result<String> {
        let mut keys = self.saved_keys(hub).await?;
        let placeholder = match keys.is_empty() {
            true => Some(self.placeholder_key(hub).await?),
            false => None,
        };
        keys.extend(placeholder.clone());
        let made = self.order(hub, order, keys).await;
        if let Some(id) = placeholder {
            let path = format!("{}/{id}", self.keys_path());
            if let Err(e) = self.call(hub, Method::DELETE, &path, None).await {
                tracing::warn!(
                    "couldn't delete the placeholder SSH key at {}: {e:#}",
                    self.label()
                );
            }
        }
        let made = made?;
        made.as_u64()
            .map(|n| n.to_string())
            .or_else(|| made.as_str().filter(|s| !s.is_empty()).map(String::from))
            .with_context(|| format!("{} made a server without an id: {made}", self.label()))
    }

    async fn order(self, hub: &Hub, order: &Order, keys: Vec<Value>) -> Result<Value> {
        let (path, body, made) = match self {
            Host::Digitalocean => (
                "/droplets",
                json!({
                    "name": order.name, "region": order.region, "size": order.plan,
                    "image": "debian-13-x64", "user_data": order.boot, "tags": [TAG],
                    "ssh_keys": keys,
                }),
                "droplet",
            ),
            Host::Hetzner => (
                "/servers",
                json!({
                    "name": order.name, "location": order.region, "server_type": order.plan,
                    "image": "debian-13", "user_data": order.boot, "labels": { TAG: "server" },
                    "ssh_keys": keys,
                }),
                "server",
            ),
        };
        Ok(self.call(hub, Method::POST, path, Some(body)).await?[made]["id"].clone())
    }

    pub async fn give_back(self, hub: &Hub, id: &str) -> Result<()> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            bail!("{id} isn't a {} server", self.label());
        }
        let path = match self {
            Host::Digitalocean => format!("/droplets/{id}"),
            Host::Hetzner => format!("/servers/{id}"),
        };
        match self.call(hub, Method::DELETE, &path, None).await {
            Ok(_) => Ok(()),
            Err(e) if status_of(&e) == Some(404) => Ok(()),
            Err(e) => Err(e),
        }
    }
}

fn key_nobody_holds() -> String {
    use base64::Engine;
    use rand::RngExt;
    let mut point = [0u8; 32];
    rand::rng().fill(&mut point);
    let mut blob = vec![];
    for part in [b"ssh-ed25519".as_slice(), &point] {
        blob.extend((part.len() as u32).to_be_bytes());
        blob.extend(part);
    }
    let text = base64::engine::general_purpose::STANDARD.encode(blob);
    format!("ssh-ed25519 {text} corra-placeholder")
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map_or(&[], Vec::as_slice)
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn texts(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().map(text).collect()
}

fn digitalocean_offers(regions: &Value, sizes: &Value) -> ServerOffers {
    ServerOffers {
        regions: list(regions, "regions")
            .iter()
            .filter(|r| r["available"] == true)
            .map(|r| ServerRegion {
                id: text(&r["slug"]),
                name: text(&r["name"]),
            })
            .collect(),
        plans: list(sizes, "sizes")
            .iter()
            .filter(|s| s["available"] == true && s["gpu_info"].is_null())
            .map(|s| ServerPlan {
                id: text(&s["slug"]),
                cpus: s["vcpus"].as_u64().unwrap_or(0) as u32,
                memory_gb: s["memory"].as_f64().unwrap_or(0.0) / 1024.0,
                disk_gb: s["disk"].as_u64().unwrap_or(0) as u32,
                monthly: s["price_monthly"].as_f64().unwrap_or(0.0),
                currency: "USD".into(),
                shared: s["slug"].as_str().is_some_and(|s| s.starts_with("s-")),
                regions: texts(&s["regions"]),
            })
            .collect(),
    }
}

fn hetzner_offers(locations: &Value, types: &Value) -> ServerOffers {
    let mut plans = vec![];
    for t in list(types, "server_types") {
        if t["architecture"] != "x86" {
            continue;
        }
        let open: Vec<&str> = list(t, "locations")
            .iter()
            .filter(|l| l["available"] == true && l["deprecation"].is_null())
            .filter_map(|l| l["name"].as_str())
            .collect();
        let mut by_price: Vec<(f64, Vec<String>)> = vec![];
        for p in list(t, "prices") {
            let (Some(at), Some(price)) = (
                p["location"].as_str().filter(|l| open.contains(l)),
                p["price_monthly"]["net"]
                    .as_str()
                    .and_then(|n| n.parse::<f64>().ok()),
            ) else {
                continue;
            };
            match by_price.iter_mut().find(|(known, _)| *known == price) {
                Some((_, regions)) => regions.push(at.into()),
                None => by_price.push((price, vec![at.into()])),
            }
        }
        for (monthly, regions) in by_price {
            plans.push(ServerPlan {
                id: text(&t["name"]),
                cpus: t["cores"].as_u64().unwrap_or(0) as u32,
                memory_gb: t["memory"].as_f64().unwrap_or(0.0),
                disk_gb: t["disk"].as_u64().unwrap_or(0) as u32,
                monthly,
                currency: "EUR".into(),
                shared: t["cpu_type"] == "shared",
                regions,
            });
        }
    }
    ServerOffers {
        regions: list(locations, "locations")
            .iter()
            .map(|l| ServerRegion {
                id: text(&l["name"]),
                name: match (l["city"].as_str(), l["country"].as_str()) {
                    (Some(city), Some(country)) => format!("{city}, {country}"),
                    _ => text(&l["name"]),
                },
            })
            .collect(),
        plans,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hetzner_plans_keep_only_what_can_be_rented_at_each_price() {
        let types = json!({ "server_types": [
            { "name": "cx33", "cores": 4, "memory": 8, "disk": 80, "cpu_type": "shared", "architecture": "x86",
              "prices": [
                { "location": "fsn1", "price_monthly": { "net": "5.4900", "gross": "6.53" } },
                { "location": "hel1", "price_monthly": { "net": "5.4900", "gross": "6.53" } },
                { "location": "ash", "price_monthly": { "net": "9.9900", "gross": "9.99" } },
                { "location": "nbg1", "price_monthly": { "net": "5.4900", "gross": "6.53" } } ],
              "locations": [
                { "name": "fsn1", "available": true, "deprecation": null },
                { "name": "hel1", "available": false, "deprecation": null },
                { "name": "ash", "available": true, "deprecation": null },
                { "name": "nbg1", "available": true, "deprecation": { "announced": "2026-01-01" } } ] },
            { "name": "cax21", "cores": 4, "memory": 8, "disk": 80, "cpu_type": "shared", "architecture": "arm",
              "prices": [{ "location": "fsn1", "price_monthly": { "net": "6", "gross": "7" } }],
              "locations": [{ "name": "fsn1", "available": true, "deprecation": null }] },
        ]});
        let got = hetzner_offers(
            &json!({ "locations": [{ "name": "fsn1", "city": "Falkenstein", "country": "DE" }] }),
            &types,
        );
        let plans: Vec<_> = got
            .plans
            .iter()
            .map(|p| (p.id.as_str(), p.monthly, p.regions.join(",")))
            .collect();
        assert_eq!(
            plans,
            [
                ("cx33", 5.49, "fsn1".to_string()),
                ("cx33", 9.99, "ash".to_string())
            ]
        );
        assert_eq!(got.regions[0].name, "Falkenstein, DE");
    }
}
