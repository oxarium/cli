//! `analytics [--range R] [--workspace-wide]`: the project's web analytics with
//! sign-ups and revenue (`contract/insights.md`, AN-01/02), or the workspace
//! summary across its projects (WS-06).

use serde_json::Value;

use super::Ctx;
use crate::cli::{AnalyticsArgs, AnalyticsRange};
use crate::error::{Error, Exit, Result};
use crate::output::value_text;

pub fn run(ctx: &Ctx, args: &AnalyticsArgs) -> Result<Exit> {
    if args.workspace_wide && matches!(args.range, Some(AnalyticsRange::Day | AnalyticsRange::Quarter)) {
        return Err(Error::usage("the workspace summary covers 7d or 30d"));
    }
    let session = ctx.session()?;
    let client = &session.client;
    let resolver = session.resolver();
    let range = args.range.map(AnalyticsRange::as_str);
    if args.workspace_wide {
        let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
        let summary = client.workspace_summary(&ws.id, range)?;
        ctx.show(&summary, |s| show_summary(ctx, s));
    } else {
        let project = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
        let env = match &ctx.global.env {
            Some(e) => Some(resolver.environment(&project, Some(e))?.id),
            None => None,
        };
        let report = client.project_analytics(&project.id, range, env.as_deref())?;
        ctx.show(&report, |r| show_report(ctx, r));
    }
    Ok(Exit::Ok)
}

/// `0.034` -> `3.4%`.
fn percent(v: &Value) -> String {
    v.as_f64().map(|f| format!("{:.1}%", f * 100.0)).unwrap_or_default()
}

/// `120 (previous 100)`.
fn with_previous(now: &Value, before: &Value) -> String {
    match (now.is_null(), before.is_null()) {
        (true, _) => String::new(),
        (false, true) => value_text(now),
        (false, false) => format!("{} (previous {})", value_text(now), value_text(before)),
    }
}

fn show_report(ctx: &Ctx, r: &Value) {
    let t = &r["totals"];
    let p = &r["previous"];
    let mut fields = vec![
        ("Range", value_text(&r["range"])),
        ("Visitors", with_previous(&t["visitors"], &p["visitors"])),
        ("Pageviews", with_previous(&t["pageviews"], &p["pageviews"])),
        ("Visits", with_previous(&t["visits"], &p["visits"])),
    ];
    if !t["new_users"].is_null() {
        fields.push(("New users", with_previous(&t["new_users"], &p["new_users"])));
        fields.push(("Active users", with_previous(&t["active_users"], &p["active_users"])));
        fields.push(("Sign-up rate", percent(&t["signup_conversion"])));
    }
    if !t["revenue"].is_null() {
        let currency = value_text(&r["currency"]);
        fields
            .push(("Revenue", format!("{} {currency}", with_previous(&t["revenue"], &p["revenue"])).trim().to_owned()));
        fields.push(("Purchase rate", percent(&t["purchase_conversion"])));
    }
    if r["estimated"] == true {
        fields.push(("Estimated", "yes (a day passed the exact-counting cap)".to_owned()));
    }
    if r["receiving"] == false {
        fields.push(("Receiving", format!("no events yet; add {}", value_text(&r["script_tag"]))));
    }
    ctx.out.fields(&fields);
    for (key, title) in [("pages", "page"), ("referrers", "referrer")] {
        if let Some(rows) = r[key].as_array().filter(|a| !a.is_empty()) {
            let rows: Vec<Vec<String>> = rows
                .iter()
                .take(10)
                .map(|row| vec![value_text(&row["key"]), value_text(&row["visitors"]), value_text(&row["pageviews"])])
                .collect();
            ctx.out.line("");
            ctx.out.table(&[title, "visitors", "pageviews"], &rows);
        }
    }
}

fn show_summary(ctx: &Ctx, s: &Value) {
    let mut fields = vec![
        ("Projects", value_text(&s["projects"])),
        ("Members", value_text(&s["members"])),
        ("Pending approvals", value_text(&s["pending_approvals"])),
        ("Active tokens", value_text(&s["active_tokens"])),
    ];
    if let Some(range) = s["range"].as_str() {
        fields.push(("Range", range.to_owned()));
    }
    if let Some(users) = s["users"].as_object() {
        fields.push((
            "Users",
            format!(
                "{} total, {} new, {} active",
                value_text(&users["total"]),
                value_text(&users["new"]),
                value_text(&users["active"])
            ),
        ));
    }
    if let Some(revenue) = s["revenue"].as_array() {
        for r in revenue {
            fields.push((
                "Revenue",
                format!(
                    "{} {} (previous {})",
                    value_text(&r["amount"]),
                    value_text(&r["currency"]),
                    value_text(&r["previous"])
                ),
            ));
        }
    }
    if let Some(traffic) = s["traffic"].as_object() {
        fields.push((
            "Traffic",
            format!("{} visitors, {} pageviews", value_text(&traffic["visitors"]), value_text(&traffic["pageviews"])),
        ));
    }
    if !s["firing_alerts"].is_null() {
        fields.push(("Firing alerts", value_text(&s["firing_alerts"])));
    }
    ctx.out.fields(&fields);
    if let Some(projects) = s["by_project"].as_array().filter(|p| !p.is_empty()) {
        let rows: Vec<Vec<String>> = projects
            .iter()
            .map(|p| {
                vec![
                    value_text(&p["name"]),
                    value_text(&p["users"]),
                    format!("{} {}", value_text(&p["revenue"]), value_text(&p["currency"])).trim().to_owned(),
                    value_text(&p["visitors"]),
                    value_text(&p["pageviews"]),
                    value_text(&p["firing_alerts"]),
                ]
            })
            .collect();
        ctx.out.line("");
        ctx.out.table(&["project", "users", "revenue", "visitors", "pageviews", "alerts"], &rows);
    }
}
