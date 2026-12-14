//! `billing connections|connect|products|payments|redeliver`
//! (`contract/billing.md`).
//!
//! Payment-provider credentials are never arguments: `connect` reads them
//! from `OXA_<PROVIDER>_<FIELD>` exactly as the MCP tool does, sends them once
//! and never prints them. Connections, products and prices changed by a token
//! wait for approval (exit 10).

use serde_json::{Map, Value, json};

use super::users::find_user;
use super::{Ctx, Session, page_request, value_page};
use crate::api::billing::{PaymentFilter, Scope};
use crate::api::url::is_uuid;
use crate::api::{Change, Client, Json, collect_pages};
use crate::cli::{BillingCmd, PaymentProvider, ProductFields, ProductsCmd};
use crate::error::{Error, Exit, Result};
use crate::mcp::billing::{Provider, credentials, without_secrets};
use crate::output::{short_time, value_text};
use crate::sanitize::display;

pub fn run(ctx: &Ctx, cmd: BillingCmd) -> Result<Exit> {
    let session = ctx.session()?;
    match cmd {
        BillingCmd::Connections { workspace_wide } => {
            let id = scope_id(ctx, &session, workspace_wide)?;
            let list = session.client.connections(scope(&id, workspace_wide))?;
            ctx.show(&list, |l| show_connections(ctx, l));
            Ok(Exit::Ok)
        }
        BillingCmd::Connect {
            provider,
            mode,
            methods,
            workspace_wide,
            disable,
            bank_name,
            bank_account,
            bank_holder,
        } => {
            let provider = mcp_provider(provider);
            let mut body = Map::new();
            if !methods.is_empty() {
                let names: Vec<&str> = methods.iter().map(|m| m.as_str()).collect();
                body.insert("methods".into(), json!(names));
            }
            if disable {
                body.insert("enabled".into(), json!(false));
            }
            if let (Some(name), Some(number), Some(holder)) = (bank_name, bank_account, bank_holder) {
                if provider != Provider::Manual {
                    return Err(Error::usage("--bank-* is for the manual provider only"));
                }
                body.insert("bank".into(), json!({ "name": name, "account_number": number, "account_holder": holder }));
            }
            match credentials(provider, None)? {
                Some(c) => {
                    body.insert("credentials".into(), Value::Object(c));
                }
                None if !provider.credential_fields().is_empty() => ctx.out.note(&format!(
                    "No credentials in the environment ({}); the stored ones are kept.",
                    provider
                        .credential_fields()
                        .iter()
                        .map(|f| crate::brand::env_var(&format!("{}_{}", provider.as_str(), f).to_uppercase()))
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
                None => {}
            }
            let body = Value::Object(body);
            let id = scope_id(ctx, &session, workspace_wide)?;
            let change = session.client.configure_connection(
                scope(&id, workspace_wide),
                provider.as_str(),
                mode.as_str(),
                &body,
                ctx.reason(),
            );
            drop(body);
            match change? {
                Change::Applied(connection) => {
                    let raw = without_secrets(connection.raw);
                    if ctx.out.is_json() {
                        ctx.out.json_value(&raw);
                    } else {
                        ctx.out.success(&format!(
                            "Configured {} ({}): {}",
                            provider.as_str(),
                            mode.as_str(),
                            display(&value_text(&raw["status"]))
                        ));
                        if let Some(message) = raw["status_message"].as_str() {
                            ctx.out.line(&format!("status       {}", display(message)));
                        }
                        if let Some(url) = raw["notification_url"].as_str() {
                            ctx.out.line(&format!("notification {}", display(url)));
                            ctx.out.note("Paste the notification URL into the provider's dashboard.");
                        }
                    }
                    Ok(Exit::Ok)
                }
                Change::Held(approval) => {
                    ctx.out.held(&approval);
                    Ok(Exit::HeldForApproval)
                }
            }
        }
        BillingCmd::Products(cmd) => products(ctx, &session, cmd),
        BillingCmd::Payments { status, search, user, page } => {
            let client = &session.client;
            let resolver = session.resolver();
            let project = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
            let env = match &ctx.global.env {
                Some(e) => Some(resolver.environment(&project, Some(e))?.id),
                None => None,
            };
            let user_id = match &user {
                Some(u) => {
                    let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
                    Some(find_user(client, &ws.id, u)?.id)
                }
                None => None,
            };
            let filter = PaymentFilter {
                environment_id: env.as_deref(),
                status: status.map(|s| s.as_str()),
                user_id: user_id.as_deref(),
                search: search.as_deref(),
            };
            let payments = collect_pages(&page_request(&page), |limit, cursor| {
                value_page(client.payments_page(&project.id, &filter, limit, cursor)?)
            })?;
            ctx.show(&payments, |p| {
                let rows: Vec<Vec<String>> = p
                    .data
                    .iter()
                    .map(|p| {
                        vec![
                            value_text(&p["reference"]),
                            value_text(&p["status"]),
                            format!("{} {}", value_text(&p["amount"]), value_text(&p["currency"])),
                            value_text(&p["product_name"]),
                            value_text(&p["customer_email"]),
                            value_text(&p["method"]),
                            short_time(p["created_at"].as_str().unwrap_or("")),
                        ]
                    })
                    .collect();
                ctx.out.table(&["reference", "status", "amount", "product", "customer", "method", "created"], &rows);
            });
            ctx.more_hint(payments.value.next_cursor.as_deref());
            Ok(Exit::Ok)
        }
        BillingCmd::Redeliver { payment, all } => redeliver(ctx, &session, &payment, all),
    }
}

fn mcp_provider(p: PaymentProvider) -> Provider {
    match p {
        PaymentProvider::Manual => Provider::Manual,
        PaymentProvider::Midtrans => Provider::Midtrans,
        PaymentProvider::Xendit => Provider::Xendit,
        PaymentProvider::Stripe => Provider::Stripe,
    }
}

fn scope(id: &str, workspace_wide: bool) -> Scope<'_> {
    if workspace_wide { Scope::Workspace(id) } else { Scope::Project(id) }
}

fn scope_id(ctx: &Ctx, session: &Session, workspace_wide: bool) -> Result<String> {
    let resolver = session.resolver();
    Ok(if workspace_wide {
        resolver.workspace(ctx.global.workspace.as_deref())?.id
    } else {
        resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?.id
    })
}

fn data(v: &Value) -> &[Value] {
    v.get("data").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

fn show_connections(ctx: &Ctx, list: &Value) {
    let rows: Vec<Vec<String>> = data(list)
        .iter()
        .map(|c| {
            vec![
                value_text(&c["provider"]),
                value_text(&c["mode"]),
                value_text(&c["scope"]),
                value_text(&c["methods"]),
                value_text(&c["status"]),
                value_text(&c["notification_url"]),
            ]
        })
        .collect();
    ctx.out.table(&["provider", "mode", "scope", "methods", "status", "notification url"], &rows);
    if let Some(in_effect) = list["in_effect"].as_array().filter(|e| !e.is_empty()) {
        let rows: Vec<Vec<String>> = in_effect
            .iter()
            .map(|e| {
                vec![
                    value_text(&e["mode"]),
                    value_text(&e["method"]),
                    value_text(&e["provider"]),
                    value_text(&e["scope"]),
                ]
            })
            .collect();
        ctx.out.line("");
        ctx.out.line("In effect at checkout:");
        ctx.out.table(&["mode", "method", "provider", "from"], &rows);
    }
}

fn products(ctx: &Ctx, session: &Session, cmd: ProductsCmd) -> Result<Exit> {
    let client = &session.client;
    // Local input first.
    let fields = match &cmd {
        ProductsCmd::Create { key, fields, .. } | ProductsCmd::Update { key, fields, .. } => {
            check_key(key)?;
            Some(field_body(fields)?)
        }
        ProductsCmd::List => None,
    };
    let project = session.resolver().project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    match cmd {
        ProductsCmd::List => {
            let list = client.products(&project.id)?;
            ctx.show(&list, |l| {
                let rows: Vec<Vec<String>> = data(l)
                    .iter()
                    .map(|p| {
                        vec![
                            value_text(&p["key"]),
                            value_text(&p["name"]),
                            value_text(&p["kind"]),
                            format!("{} {}", value_text(&p["amount"]), value_text(&p["currency"])).trim().to_owned(),
                            value_text(&p["interval"]),
                            value_text(&p["entitlement"]),
                            if p["active"] == true { "yes".into() } else { "archived".into() },
                        ]
                    })
                    .collect();
                ctx.out.table(&["key", "name", "kind", "price", "interval", "entitlement", "active"], &rows);
            });
            Ok(Exit::Ok)
        }
        ProductsCmd::Create { key, kind, name, .. } => {
            let mut body = fields.unwrap_or_default();
            body.insert("key".into(), json!(key));
            body.insert("kind".into(), json!(kind.as_str()));
            body.insert("name".into(), json!(name));
            let change = client.create_product(&project.id, &Value::Object(body), ctx.reason())?;
            product_change(ctx, change, "Created")
        }
        ProductsCmd::Update { key, name, archive, unarchive, .. } => {
            let mut body = fields.unwrap_or_default();
            if let Some(name) = name {
                body.insert("name".into(), json!(name));
            }
            if archive || unarchive {
                body.insert("active".into(), json!(unarchive));
            }
            if let Some(Value::Object(t)) = body.get_mut("top_up") {
                // A top-up's ledger cannot change.
                t.remove("ledger");
            }
            if body.is_empty() {
                return Err(Error::usage("nothing to change; see `billing products update --help`"));
            }
            let list = client.products(&project.id)?;
            let id = data(&list.raw)
                .iter()
                .find(|p| p["key"] == key.as_str())
                .and_then(|p| p["id"].as_str())
                .ok_or_else(|| Error::not_found(format!("no product with the key {key:?}")))?
                .to_owned();
            let change = client.update_product(&id, &Value::Object(body), ctx.reason())?;
            product_change(ctx, change, "Updated")
        }
    }
}

fn product_change(ctx: &Ctx, change: Change<Json<Value>>, what: &str) -> Result<Exit> {
    match change {
        Change::Applied(product) => {
            ctx.show(&product, |p| {
                ctx.out.success(&format!(
                    "{what} {} (price version {})",
                    display(&value_text(&p["key"])),
                    value_text(&p["price_version"])
                ));
            });
            Ok(Exit::Ok)
        }
        Change::Held(approval) => {
            ctx.out.held(&approval);
            Ok(Exit::HeldForApproval)
        }
    }
}

/// The optional product fields given on the command line.
fn field_body(f: &ProductFields) -> Result<Map<String, Value>> {
    let mut body = Map::new();
    if let Some(d) = &f.description {
        body.insert("description".into(), json!(d));
    }
    if let Some(a) = f.amount {
        body.insert("amount".into(), json!(a));
    }
    if let Some(i) = f.interval {
        body.insert("interval".into(), json!(i.as_str()));
    }
    if let Some(e) = &f.entitlement {
        body.insert("entitlement".into(), json!(e));
    }
    if let Some(d) = f.access_days {
        body.insert("access_days".into(), json!(d));
    }
    if let Some(d) = f.grace_days {
        body.insert("grace_days".into(), json!(d));
    }
    if let Some(t) = &f.top_up {
        let v: Value =
            serde_json::from_str(t).map_err(|e| Error::invalid(format!("--top-up is not valid JSON: {e}")))?;
        if !v.is_object() {
            return Err(Error::invalid("--top-up must be a JSON object"));
        }
        body.insert("top_up".into(), v);
    }
    Ok(body)
}

fn check_key(key: &str) -> Result<()> {
    if super::users::is_attribute_name(key) {
        Ok(())
    } else {
        Err(Error::invalid(format!("invalid product key {key:?}: a-z, 0-9 and _, starting with a letter (max 40)")))
    }
}

/// Resends the payment's failed webhook deliveries (every one with `all`).
fn redeliver(ctx: &Ctx, session: &Session, payment: &str, all: bool) -> Result<Exit> {
    let client = &session.client;
    let project = session.resolver().project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    let payment_id = payment_id(client, &project.id, payment)?;
    let detail = client.payment(&project.id, &payment_id)?;
    let deliveries: Vec<&Value> = detail.raw["deliveries"]
        .as_array()
        .map(|d| d.iter().filter(|d| all || d["status"] == "failed").collect())
        .unwrap_or_default();
    if deliveries.is_empty() {
        if ctx.out.is_json() {
            ctx.out.json_value(&json!({ "data": [] }));
        } else {
            ctx.out.note(if all {
                "The payment has no webhook deliveries."
            } else {
                "No failed webhook delivery for this payment (--all resends every one)."
            });
        }
        return Ok(Exit::Ok);
    }
    let mut results = Vec::new();
    let mut rows = Vec::new();
    for d in deliveries {
        let id = d["id"].as_str().ok_or_else(|| Error::invalid_response("a delivery without an id"))?;
        let queued = client.redeliver(id, ctx.reason())?;
        rows.push(vec![value_text(&d["event"]), value_text(&d["event_id"]), id.to_owned(), "queued".into()]);
        results.push(queued.raw);
    }
    if ctx.out.is_json() {
        ctx.out.json_value(&json!({ "data": results }));
    } else {
        ctx.out.table(&["event", "event id", "delivery", "result"], &rows);
        ctx.out.note("The same events (same X-Event-Id) are sent again; the receiving backend must handle each once.");
    }
    Ok(Exit::Ok)
}

/// A payment id as is; a reference through the payments list's `search`.
fn payment_id(client: &Client, project_id: &str, selector: &str) -> Result<String> {
    if is_uuid(selector) {
        return Ok(selector.to_owned());
    }
    let filter = PaymentFilter { search: Some(selector), ..PaymentFilter::default() };
    let page = client.payments_page(project_id, &filter, Some(100), None)?;
    data(&page.raw)
        .iter()
        .find(|p| p["reference"].as_str().is_some_and(|r| r.eq_ignore_ascii_case(selector)))
        .and_then(|p| p["id"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| Error::not_found(format!("no payment with the reference {selector:?}")))
}
