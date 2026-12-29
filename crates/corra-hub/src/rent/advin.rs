use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use corra_proto::{ServerOffers, ServerPlan, ServerRegion};
use reqwest::Method;
use serde_json::{Value, json};

use super::{HOURS_A_MONTH, Host, NotOrdered, Order, Returned, list, text};
use crate::hub::Hub;
use crate::providers::http::status_of;

const HOST: Host = Host::Advin;
const DEBIAN_13: &str = "314a267c-92d1-46c8-aeb8-e01cdcdfb662";
const LOOKS: u32 = 8;
const LOOK_EVERY: Duration = Duration::from_secs(3);

async fn call(hub: &Hub, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
    HOST.call(hub, method, path, body).await
}

fn number(v: &Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0.0)
}

pub(super) fn offers(catalog: &Value) -> ServerOffers {
    let currency = catalog["currency"].as_str().unwrap_or("USD");
    let mut out = ServerOffers::default();
    for place in list(catalog, "groups")
        .iter()
        .flat_map(|g| list(g, "locations"))
    {
        let region = place["location_id"].to_string();
        if !out.regions.iter().any(|r| r.id == region) {
            out.regions.push(ServerRegion {
                id: region.clone(),
                name: text(&place["display_name"]),
            });
        }
        for p in list(place, "plans") {
            if p["available"] != true || p["hdd"] == true {
                continue;
            }
            let monthly = number(&p["price"]);
            out.plans.push(ServerPlan {
                id: text(&p["key"]),
                name: text(&p["name"]),
                cpus: p["vcpu_cores"].as_u64().unwrap_or(0) as u32,
                memory_gb: number(&p["memory"]) / 1000.0,
                disk_gb: p["primary_disk"].as_u64().unwrap_or(0) as u32,
                monthly,
                hourly: monthly / HOURS_A_MONTH,
                currency: currency.into(),
                shared: true,
                regions: vec![region.clone()],
            });
        }
    }
    out
}

struct Rental<'a> {
    order: &'a str,
    script: &'a str,
}

impl Rental<'_> {
    fn parse(rental: &str) -> Result<Rental<'_>> {
        let uuid = |s: &str| s.len() == 36 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
        rental
            .split_once('/')
            .filter(|(order, script)| uuid(order) && uuid(script))
            .map(|(order, script)| Rental { order, script })
            .ok_or_else(|| anyhow!("{rental} isn't an {} order", HOST.label()))
    }
}

pub(super) async fn rent(hub: &Hub, order: &Order) -> Result<String> {
    let script = json!({ "name": order.name, "type": "bash", "content": order.boot });
    let script = call(hub, Method::POST, "/user-scripts", Some(script))
        .await
        .and_then(|s| {
            s["id"]
                .as_str()
                .map(String::from)
                .with_context(|| format!("{} saved a script without an id", HOST.label()))
        })
        .map_err(NotOrdered)?;
    match place(hub, order, &script).await {
        Ok(made) => Ok(format!("{made}/{script}")),
        Err(e) => {
            drop_script(hub, &script).await;
            Err(e)
        }
    }
}

async fn quote(hub: &Hub, order: &Order) -> Result<Value> {
    let wanted = json!({ "plan_key": order.plan, "billing_cycle": "monthly" });
    let quote = call(hub, Method::POST, "/servers/quote", Some(wanted)).await?;
    if quote["postpaid"] != true {
        bail!(
            "this {} team pays by the month up front; make one that pays by the hour, and a key for it",
            HOST.label()
        );
    }
    Ok(quote)
}

async fn place(hub: &Hub, order: &Order, script: &str) -> Result<String> {
    let quote = quote(hub, order).await.map_err(NotOrdered)?;
    let body = json!({
        "quote_token": quote["quote_token"], "quantity": 1,
        "hostnames": [order.name], "labels": [order.name],
        "template_uuid": DEBIAN_13, "user_script": script,
        "account_password": crate::hub::new_token("pw"),
    });
    let made = call(hub, Method::POST, "/servers", Some(body)).await?;
    made["orders"][0]["uuid"]
        .as_str()
        .map(String::from)
        .with_context(|| format!("{} took an order without an id: {made}", HOST.label()))
}

pub(super) async fn find(hub: &Hub, name: &str) -> Result<Option<String>> {
    let ours = |v: &Value| v["label"] == name || v["name"] == name || v["hostname"] == name;
    let orders = call(hub, Method::GET, "/servers/orders", None).await?;
    let servers = call(hub, Method::GET, "/servers", None).await?;
    let order = list(&orders, "items")
        .iter()
        .chain(servers.as_array().into_iter().flatten())
        .find(|v| ours(v))
        .map(|v| text(&v["uuid"]));
    let scripts = call(hub, Method::GET, "/user-scripts", None).await?;
    let script = scripts
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["name"] == name)
        .map(|s| text(&s["id"]));
    Ok(match (order, script) {
        (Some(order), script) => Some(format!(
            "{order}/{}",
            script.unwrap_or_else(|| order.clone())
        )),
        (None, Some(script)) => {
            drop_script(hub, &script).await;
            None
        }
        (None, None) => None,
    })
}

async fn drop_script(hub: &Hub, script: &str) {
    let path = format!("/user-scripts/{script}");
    if let Err(e) = call(hub, Method::DELETE, &path, None).await
        && status_of(&e) != Some(404)
    {
        tracing::warn!("couldn't delete a setup script at {}: {e:#}", HOST.label());
    }
}

async fn outstanding(hub: &Hub, order: &str) -> Result<Option<Value>> {
    let all = call(hub, Method::GET, "/servers/orders", None).await?;
    Ok(list(&all, "items")
        .iter()
        .find(|o| o["uuid"] == order)
        .cloned())
}

pub(super) async fn joined(hub: &Hub, rental: &str) -> Result<()> {
    drop_script(hub, Rental::parse(rental)?.script).await;
    Ok(())
}

pub(super) async fn trouble(hub: &Hub, rental: &str) -> Result<Option<String>> {
    let Some(o) = outstanding(hub, Rental::parse(rental)?.order).await? else {
        return Ok(None);
    };
    let stuck = matches!(
        o["status"].as_str(),
        Some("failed" | "payment_review" | "expired" | "cancelled")
    ) || o["purchase_status"] == "needs_funds";
    Ok(stuck.then(|| {
        o["progress_message"]
            .as_str()
            .or_else(|| o["status_label"].as_str())
            .unwrap_or("its setup failed")
            .trim_end_matches('.')
            .to_string()
    }))
}

async fn server_of(hub: &Hub, order: &str) -> Result<Option<String>> {
    let all = call(hub, Method::GET, "/servers", None).await?;
    Ok(all
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["uuid"] == order)
        .map(|s| text(&s["id"])))
}

pub(super) async fn has(hub: &Hub, rental: &str) -> Result<bool> {
    let order = Rental::parse(rental)?.order;
    Ok(server_of(hub, order).await?.is_some() || outstanding(hub, order).await?.is_some())
}

pub(super) async fn give_back(hub: &Hub, rental: &str) -> Result<Returned> {
    let Rental { order, script } = Rental::parse(rental)?;
    if let Some(server) = server_of(hub, order).await? {
        cancel(hub, &server).await?;
        for _ in 0..LOOKS {
            if server_of(hub, order).await?.is_none() {
                drop_script(hub, script).await;
                return Ok(Returned::Gone);
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
        return Ok(Returned::NotYet(format!(
            "{} is still deleting it",
            HOST.label()
        )));
    }
    let Some(o) = outstanding(hub, order).await? else {
        return Ok(Returned::NotYet(format!(
            "{} never delivered it, and may still do",
            HOST.label()
        )));
    };
    if o["can_cancel"] == true {
        let path = format!("/servers/orders/{order}/cancel");
        call(hub, Method::POST, &path, None).await?;
        drop_script(hub, script).await;
        return Ok(Returned::Gone);
    }
    Ok(Returned::NotYet(match o["status"].as_str() {
        Some("failed" | "payment_review") => format!(
            "{} couldn't set it up, but may still deliver it",
            HOST.label()
        ),
        _ => format!(
            "{} is still setting it up, and can't cancel that",
            HOST.label()
        ),
    }))
}

async fn cancel(hub: &Hub, server: &str) -> Result<()> {
    let services = call(hub, Method::GET, "/billing/managed-services", None).await?;
    let service = list(&services, "items")
        .iter()
        .find(|s| s["server_id"] == server)
        .map(|s| s["service_id"].to_string())
        .with_context(|| {
            format!(
                "{} doesn't say which service server {server} is billed as; cancel it in its console",
                HOST.label()
            )
        })?;
    let path = format!("/billing/managed-services/{service}/cancel");
    let now = json!({ "type": "immediate" });
    match call(hub, Method::POST, &path, Some(now)).await {
        Ok(_) => Ok(()),
        Err(e) if status_of(&e) == Some(400) => {
            tracing::warn!(
                "{} took a cancellation with a complaint: {e:#}",
                HOST.label()
            );
            Ok(())
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_is_offered_where_it_is_in_stock_at_its_hourly_price() {
        let plan = |name: &str, available: bool, hdd: bool| {
            json!({ "key": format!("key-{name}"), "id": "20", "name": name, "tier": null, "vcpu_cores": 4,
                "memory": 16000, "disk": 128, "bandwidth": 2000, "hdd": hdd, "primary_disk": 128, "hdd_disk": 0,
                "price": "16.80", "deployment_time": "Instant", "available": available, "stock": 1 })
        };
        let catalog = json!({ "enabled": true, "currency": "USD", "groups": [
            { "id": "2", "name": "KVM Standard VPS", "locations": [
                { "id": "2-32", "location_id": 32, "display_name": "Johor Bahru, MY",
                  "plans": [plan("Standard 2", false, false)] },
                { "id": "2-16", "location_id": 16, "display_name": "Nuremberg, DE",
                  "plans": [plan("Standard 3", true, false)] } ] },
            { "id": "7", "name": "KVM Storage VPS", "locations": [
                { "id": "7-16", "location_id": 16, "display_name": "Nuremberg, DE",
                  "plans": [plan("Storage 1", true, true)] } ] } ] });
        let got = offers(&catalog);
        assert_eq!(got.regions.len(), 2);
        assert_eq!(got.plans.len(), 1);
        let p = &got.plans[0];
        assert_eq!(
            (p.id.as_str(), p.name.as_str()),
            ("key-Standard 3", "Standard 3")
        );
        assert_eq!((p.cpus, p.memory_gb, p.disk_gb), (4, 16.0, 128));
        assert_eq!((p.monthly, p.hourly), (16.8, 0.025));
        assert_eq!(p.regions, ["16"]);
    }

    #[test]
    fn a_rental_that_isnt_an_order_never_reaches_a_path() {
        let id = "0d0d0d0d-1111-4222-8333-444444444444";
        assert!(Rental::parse(&format!("{id}/{id}")).is_ok());
        for bad in ["", "4242", id, &format!("{id}/../servers"), "../x/y"] {
            assert!(Rental::parse(bad).is_err(), "{bad}");
        }
    }
}
