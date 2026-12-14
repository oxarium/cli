//! `ledger list|balance|balances|adjust` (`contract/billing.md`, LG-01..04).
//!
//! An adjustment needs an `Idempotency-Key`. Without `--key` one is derived
//! from the adjustment itself (as the MCP tool does), so running the same
//! command again after a timeout does not move the balance twice; pass a new
//! `--key` to make an identical second adjustment on purpose. A token's
//! adjustment waits for approval (exit 10).

use serde_json::{Value, json};

use super::users::find_user;
use super::{Ctx, page_request, value_page};
use crate::api::billing::is_ledger_name;
use crate::api::{Change, collect_pages};
use crate::cli::LedgerCmd;
use crate::error::{Error, Exit, Result};
use crate::mcp::billing::{Adjustment, adjustment_key};
use crate::output::{short_time, value_text};
use crate::sanitize::display;

pub fn run(ctx: &Ctx, cmd: LedgerCmd) -> Result<Exit> {
    match &cmd {
        LedgerCmd::Balance { ledger: Some(ledger), .. } | LedgerCmd::Balances { ledger, .. } => check_ledger(ledger)?,
        LedgerCmd::Adjust { ledger, key, reference, .. } => {
            check_ledger(ledger)?;
            if let Some(k) = key
                && !(8..=100).contains(&k.len())
            {
                return Err(Error::invalid("--key needs 8-100 characters"));
            }
            if reference.as_ref().is_some_and(|r| r.trim().is_empty() || r.chars().count() > 200) {
                return Err(Error::invalid("--reference needs 1-200 characters"));
            }
        }
        _ => {}
    }
    let session = ctx.session()?;
    let client = &session.client;
    let ws = session.resolver().workspace(ctx.global.workspace.as_deref())?;
    match cmd {
        LedgerCmd::List => {
            let ledgers = client.ledgers(&ws.id)?;
            ctx.show(&ledgers, |l| {
                let rows: Vec<Vec<String>> = l["data"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                    .iter()
                    .map(|l| {
                        vec![
                            value_text(&l["name"]),
                            value_text(&l["unit"]),
                            value_text(&l["scope"]),
                            value_text(&l["accounts"]),
                            value_text(&l["total"]),
                            value_text(&l["credit_by"]),
                            value_text(&l["integrity"]["status"]),
                        ]
                    })
                    .collect();
                ctx.out.table(&["name", "unit", "scope", "accounts", "total", "credit by", "integrity"], &rows);
            });
        }
        LedgerCmd::Balance { user, ledger } => {
            let found = find_user(client, &ws.id, &user)?;
            let balances = match &ledger {
                Some(ledger) => client.ledger_balances(&ws.id, ledger, Some(&found.id), None, None)?,
                None => client.user_balances(&ws.id, &found.id)?,
            };
            ctx.show(&balances, |b| {
                let rows: Vec<Vec<String>> = b["data"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                    .iter()
                    .map(|b| {
                        vec![
                            value_text(&b["ledger"]),
                            value_text(&b["balance"]),
                            value_text(&b["unit"]),
                            short_time(b["updated_at"].as_str().unwrap_or("")),
                        ]
                    })
                    .collect();
                if rows.is_empty() {
                    ctx.out.note("No balance yet.");
                } else {
                    ctx.out.table(&["ledger", "balance", "unit", "updated"], &rows);
                }
            });
        }
        LedgerCmd::Balances { ledger, page } => {
            let balances = collect_pages(&page_request(&page), |limit, cursor| {
                value_page(client.ledger_balances(&ws.id, &ledger, None, limit, cursor)?)
            })?;
            ctx.show(&balances, |p| {
                let rows: Vec<Vec<String>> = p
                    .data
                    .iter()
                    .map(|b| {
                        vec![
                            value_text(&b["email"]),
                            value_text(&b["balance"]),
                            short_time(b["updated_at"].as_str().unwrap_or("")),
                            value_text(&b["user_id"]),
                        ]
                    })
                    .collect();
                ctx.out.table(&["email", "balance", "updated", "user id"], &rows);
            });
            ctx.more_hint(balances.value.next_cursor.as_deref());
        }
        LedgerCmd::Adjust { ledger, user, credit, debit, reference, key } => {
            let reason =
                ctx.reason().map(str::trim).filter(|r| !r.is_empty()).ok_or_else(|| {
                    Error::usage("pass --reason: it is shown in the person's history (1-200 characters)")
                })?;
            if reason.chars().count() > 200 {
                return Err(Error::invalid("--reason needs 1-200 characters"));
            }
            let (direction, amount) = match (credit, debit) {
                (Some(n), None) => ("credit", n),
                (None, Some(n)) => ("debit", n),
                _ => return Err(Error::usage("pass exactly one of --credit and --debit")),
            };
            let found = find_user(client, &ws.id, &user)?;
            let reference = reference.as_deref().map(str::trim);
            let key = key.unwrap_or_else(|| {
                adjustment_key(
                    "cli",
                    &Adjustment {
                        workspace_id: &ws.id,
                        ledger: &ledger,
                        user_id: &found.id,
                        direction,
                        amount,
                        reason,
                        reference,
                    },
                )
            });
            let mut body = json!({ "user_id": found.id, "direction": direction, "amount": amount, "reason": reason });
            if let Some(r) = reference {
                body["reference"] = json!(r);
            }
            match client.adjust_balance(&ws.id, &ledger, &body, &key, Some(reason))? {
                Change::Applied(entry) => {
                    ctx.show(&entry, |e| applied(ctx, e, direction, &ledger));
                    if !ctx.out.is_json() {
                        ctx.out.note(&format!("Idempotency-Key {}", display(&key)));
                    }
                }
                Change::Held(approval) => {
                    ctx.out.held(&approval);
                    if !ctx.out.is_json() {
                        ctx.out.note(&format!(
                            "Idempotency-Key {}: running the same command again does not adjust twice.",
                            display(&key)
                        ));
                    }
                    return Ok(Exit::HeldForApproval);
                }
            }
        }
    }
    Ok(Exit::Ok)
}

fn applied(ctx: &Ctx, e: &Value, direction: &str, ledger: &str) {
    let verb = if direction == "credit" { "Credited" } else { "Debited" };
    let who = e["email"].as_str().or(e["user_id"].as_str()).unwrap_or("");
    let replayed = if e["replayed"] == true { " (already applied earlier with this key; not moved again)" } else { "" };
    ctx.out.success(&format!(
        "{verb} {} {} {}{replayed}; balance now {}",
        value_text(&e["amount"]),
        display(ledger),
        if direction == "credit" { format!("to {}", display(who)) } else { format!("from {}", display(who)) },
        value_text(&e["balance_after"])
    ));
}

fn check_ledger(name: &str) -> Result<()> {
    if is_ledger_name(name) {
        Ok(())
    } else {
        Err(Error::invalid(format!("invalid ledger name {name:?}: a-z, 0-9 and _, starting with a letter (max 30)")))
    }
}
