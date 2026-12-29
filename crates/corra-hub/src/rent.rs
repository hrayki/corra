mod advin;

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use corra_proto::{ServerOffers, ServerPlan, ServerRegion};
use reqwest::Method;
use serde_json::{Value, json};

use crate::hub::Hub;
use crate::providers::http::{Api, optional_secret, status_of, unless_gone};

pub const DIGITALOCEAN_KEY: &str = "digitalocean.token";
pub const HETZNER_KEY: &str = "hetzner.token";
pub const ADVIN_KEY: &str = "advin.token";
const TAG: &str = "corra";
const LEAST_MEMORY_GB: f64 = 2.0;
const LEAST_DISK_GB: u32 = 40;
const HOURS_A_MONTH: f64 = 672.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    Advin,
    Digitalocean,
    Hetzner,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Returned {
    Gone,
    StillThere(String),
    NotYet(String),
}

pub struct Order {
    pub name: String,
    pub region: String,
    pub plan: String,
    pub boot: String,
}

impl Host {
    pub const ALL: [Host; 3] = [Host::Advin, Host::Digitalocean, Host::Hetzner];

    pub fn parse(s: &str) -> Result<Host> {
        Host::ALL
            .into_iter()
            .find(|h| h.id() == s)
            .ok_or_else(|| anyhow!("Corra can't rent servers from {s}"))
    }

    pub fn id(self) -> &'static str {
        match self {
            Host::Advin => "advin",
            Host::Digitalocean => "digitalocean",
            Host::Hetzner => "hetzner",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Host::Advin => "Advin Servers",
            Host::Digitalocean => "DigitalOcean",
            Host::Hetzner => "Hetzner",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Host::Advin => ADVIN_KEY,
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
        let key = optional_secret(hub, self.key())
            .await?
            .ok_or_else(|| anyhow!("add a {} key under Settings › Accounts first", self.label()))?;
        self.call_with(hub, &key, method, path, body).await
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
            Host::Advin => "/servers/orders",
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
            Host::Advin => advin::offers(
                &self
                    .call(hub, Method::GET, "/servers/catalog", None)
                    .await?,
            ),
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

    pub async fn rent(self, hub: &Hub, order: &Order) -> Result<String> {
        match self {
            Host::Advin => advin::rent(hub, order).await,
            Host::Digitalocean => DIGITALOCEAN.rent(self, hub, order).await,
            Host::Hetzner => HETZNER.rent(self, hub, order).await,
        }
    }

    pub async fn find(self, hub: &Hub, name: &str) -> Result<Option<String>> {
        match self {
            Host::Advin => advin::find(hub, name).await,
            Host::Digitalocean => DIGITALOCEAN.find(self, hub, name).await,
            Host::Hetzner => HETZNER.find(self, hub, name).await,
        }
    }

    pub async fn has(self, hub: &Hub, rental: &str) -> Result<bool> {
        match self {
            Host::Advin => advin::has(hub, rental).await,
            Host::Digitalocean => DIGITALOCEAN.has(self, hub, rental).await,
            Host::Hetzner => HETZNER.has(self, hub, rental).await,
        }
    }

    pub async fn joined(self, hub: &Hub, rental: &str) -> Result<()> {
        match self {
            Host::Advin => advin::joined(hub, rental).await,
            Host::Digitalocean | Host::Hetzner => Ok(()),
        }
    }

    pub async fn trouble(self, hub: &Hub, rental: &str) -> Result<Option<String>> {
        match self {
            Host::Advin => advin::trouble(hub, rental).await,
            Host::Digitalocean | Host::Hetzner => Ok(None),
        }
    }

    pub async fn give_back(self, hub: &Hub, rental: &str) -> Result<Returned> {
        match self {
            Host::Advin => advin::give_back(hub, rental).await,
            Host::Digitalocean => DIGITALOCEAN.give_back(self, hub, rental).await,
            Host::Hetzner => HETZNER.give_back(self, hub, rental).await,
        }
    }
}

struct Cloud {
    keys: &'static str,
    servers: &'static str,
    listed: &'static str,
    named: fn(&str) -> String,
    made: &'static str,
    body: fn(&Order) -> Value,
}

const DIGITALOCEAN: Cloud = Cloud {
    keys: "/account/keys",
    servers: "/droplets",
    listed: "droplets",
    named: |name| format!("/droplets?name={name}"),
    made: "droplet",
    body: |o| {
        json!({
            "name": o.name, "region": o.region, "size": o.plan,
            "image": "debian-13-x64", "user_data": o.boot, "tags": [TAG],
        })
    },
};

const HETZNER: Cloud = Cloud {
    keys: "/ssh_keys",
    servers: "/servers",
    listed: "servers",
    named: |name| format!("/servers?name={name}"),
    made: "server",
    body: |o| {
        json!({
            "name": o.name, "location": o.region, "server_type": o.plan,
            "image": "debian-13", "user_data": o.boot, "labels": { TAG: "server" },
        })
    },
};

impl Cloud {
    async fn saved_keys(&self, host: Host, hub: &Hub) -> Result<Vec<Value>> {
        let path = format!("{}?per_page=50", self.keys);
        let saved = host.call(hub, Method::GET, &path, None).await?;
        Ok(list(&saved, "ssh_keys")
            .iter()
            .map(|k| k["id"].clone())
            .collect())
    }

    async fn placeholder_key(&self, host: Host, hub: &Hub) -> Result<Value> {
        let body = json!({ "name": "corra-placeholder", "public_key": key_nobody_holds() });
        let made = host.call(hub, Method::POST, self.keys, Some(body)).await?;
        Ok(made["ssh_key"]["id"].clone())
    }

    async fn rent(&self, host: Host, hub: &Hub, order: &Order) -> Result<String> {
        let mut keys = self.saved_keys(host, hub).await.map_err(NotOrdered)?;
        let placeholder = match keys.is_empty() {
            true => Some(self.placeholder_key(host, hub).await.map_err(NotOrdered)?),
            false => None,
        };
        keys.extend(placeholder.clone());
        let mut body = (self.body)(order);
        body["ssh_keys"] = json!(keys);
        let made = host.call(hub, Method::POST, self.servers, Some(body)).await;
        if let Some(id) = placeholder {
            let path = format!("{}/{id}", self.keys);
            if let Err(e) = host.call(hub, Method::DELETE, &path, None).await {
                tracing::warn!(
                    "couldn't delete the placeholder SSH key at {}: {e:#}",
                    host.label()
                );
            }
        }
        let made = &made?[self.made]["id"];
        id_of(made).with_context(|| format!("{} made a server without an id: {made}", host.label()))
    }

    async fn find(&self, host: Host, hub: &Hub, name: &str) -> Result<Option<String>> {
        let found = host
            .call(hub, Method::GET, &(self.named)(name), None)
            .await?;
        Ok(list(&found, self.listed)
            .iter()
            .find(|s| s["name"] == name)
            .and_then(|s| id_of(&s["id"])))
    }

    fn path(&self, host: Host, id: &str) -> Result<String> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            bail!("{id} isn't a {} server", host.label());
        }
        Ok(format!("{}/{id}", self.servers))
    }

    async fn has(&self, host: Host, hub: &Hub, id: &str) -> Result<bool> {
        let path = self.path(host, id)?;
        Ok(unless_gone(host.call(hub, Method::GET, &path, None).await)?.is_some())
    }

    async fn give_back(&self, host: Host, hub: &Hub, id: &str) -> Result<Returned> {
        let path = self.path(host, id)?;
        match host.call(hub, Method::DELETE, &path, None).await {
            Ok(_) => Ok(Returned::Gone),
            Err(e) if status_of(&e) == Some(404) => Ok(Returned::Gone),
            Err(e) => Err(e),
        }
    }
}

fn id_of(v: &Value) -> Option<String> {
    v.as_u64()
        .map(|n| n.to_string())
        .or_else(|| v.as_str().filter(|s| !s.is_empty()).map(String::from))
}

pub fn refused(e: &anyhow::Error) -> bool {
    e.is::<NotOrdered>() || status_of(e).is_some_and(|s| (400..500).contains(&s) && s != 408)
}

#[derive(Debug)]
pub struct NotOrdered(anyhow::Error);

impl std::fmt::Display for NotOrdered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.0)
    }
}

impl std::error::Error for NotOrdered {}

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
                name: text(&s["slug"]),
                cpus: s["vcpus"].as_u64().unwrap_or(0) as u32,
                memory_gb: s["memory"].as_f64().unwrap_or(0.0) / 1024.0,
                disk_gb: s["disk"].as_u64().unwrap_or(0) as u32,
                monthly: s["price_monthly"].as_f64().unwrap_or(0.0),
                hourly: s["price_hourly"].as_f64().unwrap_or(0.0),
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
        let net = |p: &Value| p["net"].as_str().and_then(|n| n.parse::<f64>().ok());
        let mut by_price: Vec<(f64, f64, Vec<String>)> = vec![];
        for p in list(t, "prices") {
            let (Some(at), Some(monthly), Some(hourly)) = (
                p["location"].as_str().filter(|l| open.contains(l)),
                net(&p["price_monthly"]),
                net(&p["price_hourly"]),
            ) else {
                continue;
            };
            match by_price.iter_mut().find(|(known, _, _)| *known == monthly) {
                Some((_, _, regions)) => regions.push(at.into()),
                None => by_price.push((monthly, hourly, vec![at.into()])),
            }
        }
        for (monthly, hourly, regions) in by_price {
            plans.push(ServerPlan {
                id: text(&t["name"]),
                name: text(&t["name"]).to_uppercase(),
                cpus: t["cores"].as_u64().unwrap_or(0) as u32,
                memory_gb: t["memory"].as_f64().unwrap_or(0.0),
                disk_gb: t["disk"].as_u64().unwrap_or(0) as u32,
                monthly,
                hourly,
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
                { "location": "fsn1", "price_hourly": { "net": "0.0088" }, "price_monthly": { "net": "5.4900", "gross": "6.53" } },
                { "location": "hel1", "price_hourly": { "net": "0.0088" }, "price_monthly": { "net": "5.4900", "gross": "6.53" } },
                { "location": "ash", "price_hourly": { "net": "0.0160" }, "price_monthly": { "net": "9.9900", "gross": "9.99" } },
                { "location": "nbg1", "price_hourly": { "net": "0.0088" }, "price_monthly": { "net": "5.4900", "gross": "6.53" } } ],
              "locations": [
                { "name": "fsn1", "available": true, "deprecation": null },
                { "name": "hel1", "available": false, "deprecation": null },
                { "name": "ash", "available": true, "deprecation": null },
                { "name": "nbg1", "available": true, "deprecation": { "announced": "2026-01-01" } } ] },
            { "name": "cax21", "cores": 4, "memory": 8, "disk": 80, "cpu_type": "shared", "architecture": "arm",
              "prices": [{ "location": "fsn1", "price_hourly": { "net": "0.0096" }, "price_monthly": { "net": "6", "gross": "7" } }],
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
