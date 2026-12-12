//! `domains list|add|show|verify|remove`: custom hostnames of an environment.

use super::Ctx;
use super::deploy::{find_service, label, target};
use crate::api::models::Domain;
use crate::api::{Client, Json};
use crate::brand;
use crate::cli::DomainsCmd;
use crate::error::{Error, Exit, Result};
use crate::output::short_time;
use crate::prompt;
use crate::sanitize::display;

pub fn run(ctx: &Ctx, cmd: DomainsCmd) -> Result<Exit> {
    match &cmd {
        DomainsCmd::Add { hostname, redirect_to, .. } => {
            for name in std::iter::once(hostname).chain(redirect_to) {
                if !is_hostname(name) {
                    return Err(Error::usage(format!(
                        "{name:?} is not a hostname: lowercase DNS name without wildcard, scheme or path (IDNs as punycode)"
                    )));
                }
            }
        }
        DomainsCmd::Remove { yes: false, .. } if !prompt::interactive() => {
            return Err(Error::usage("pass --yes to remove without a prompt"));
        }
        _ => {}
    }
    let session = ctx.session()?;
    let client = &session.client;
    let (project, env) = target(ctx, &session)?;
    match cmd {
        DomainsCmd::List => {
            let domains = client.domains(&env.id)?;
            let services = client.environment_services(&env.id).map(|s| s.value.data).unwrap_or_default();
            ctx.show(&domains, |list| {
                let rows: Vec<Vec<String>> = list
                    .data
                    .iter()
                    .map(|d| {
                        let service = services
                            .iter()
                            .find(|s| s.service_id == d.service_id)
                            .map_or_else(|| d.service_id.clone(), |s| s.service_name.clone());
                        vec![
                            d.hostname.clone(),
                            d.kind.clone(),
                            status_text(d),
                            service,
                            d.certificate_expires_at.as_deref().map(short_time).unwrap_or_default(),
                            d.id.clone(),
                        ]
                    })
                    .collect();
                ctx.out.table(&["hostname", "kind", "status", "service", "certificate until", "id"], &rows);
            });
        }
        DomainsCmd::Add { hostname, service, redirect_to } => {
            let service = find_service(client, &env.id, &service)?;
            let domain =
                client.create_domain(&env.id, &hostname, &service.service_id, redirect_to.as_deref(), ctx.reason())?;
            ctx.show(&domain, |d| {
                ctx.out.success(&format!(
                    "Added {} to {} in {}",
                    display(&d.hostname),
                    display(&service.service_name),
                    display(&label(&project, &env))
                ));
                records(ctx, d, true);
            });
        }
        DomainsCmd::Show { domain } => {
            let domain = find(client, &env.id, &domain)?;
            ctx.show(&domain, |d| {
                ctx.out.fields(&fields(d));
                records(ctx, d, false);
            });
        }
        DomainsCmd::Verify { domain } => {
            let id = find(client, &env.id, &domain)?.value.id;
            let checked = client.verify_domain(&id)?;
            ctx.show(&checked, |d| {
                ctx.out.line(&format!("{}  {}", display(&d.hostname), display(&status_text(d))));
                records(ctx, d, false);
            });
        }
        DomainsCmd::Remove { domain, yes } => {
            let found = find(client, &env.id, &domain)?.value;
            if found.kind == "default" {
                return Err(Error::usage("the generated hostname of a service cannot be removed"));
            }
            if !yes
                && !prompt::confirm(&format!("Remove {}? Requests to it stop being served.", display(&found.hostname)))?
            {
                return Err(Error::usage("cancelled; nothing was removed"));
            }
            client.delete_domain(&found.id, ctx.reason())?;
            if !ctx.out.is_json() {
                ctx.out.success(&format!("Removed {}", display(&found.hostname)));
            }
        }
    }
    Ok(Exit::Ok)
}

/// A domain of the environment by hostname or id, with its JSON.
fn find(client: &Client, env_id: &str, selector: &str) -> Result<Json<Domain>> {
    let domains = client.domains(env_id)?;
    let index = domains.value.data.iter().position(|d| d.hostname == selector || d.id == selector);
    let Some(index) = index else {
        return Err(Error::not_found(format!("domain {selector:?} not found in this environment")));
    };
    let raw = domains.raw.get("data").and_then(|d| d.get(index)).cloned().unwrap_or_default();
    let mut data = domains.value.data;
    Ok(Json { value: data.swap_remove(index), raw })
}

fn status_text(d: &Domain) -> String {
    match &d.status_message {
        Some(message) => format!("{} ({message})", d.status),
        None => d.status.clone(),
    }
}

fn fields(d: &Domain) -> Vec<(&'static str, String)> {
    let mut fields = vec![
        ("Hostname", d.hostname.clone()),
        ("Id", d.id.clone()),
        ("Kind", d.kind.clone()),
        ("Status", status_text(d)),
    ];
    if let Some(target) = &d.redirect_to {
        fields.push(("Redirects to", target.clone()));
    }
    if let Some(at) = &d.certificate_expires_at {
        fields.push(("Certificate until", short_time(at)));
    }
    if let Some(at) = &d.checked_at {
        fields.push(("Checked", short_time(at)));
    }
    fields.push(("Created", short_time(&d.created_at)));
    fields
}

/// The DNS records of a domain; after `add`, what to do with them.
fn records(ctx: &Ctx, d: &Domain, added: bool) {
    if d.dns_records.is_empty() {
        return;
    }
    if added {
        ctx.out.line("Create these DNS records at your DNS provider:");
    }
    let rows: Vec<Vec<String>> = d
        .dns_records
        .iter()
        .map(|r| {
            vec![
                r.kind.clone(),
                r.name.clone(),
                r.value.clone(),
                r.purpose.clone(),
                if r.found { "yes" } else { "no" }.to_owned(),
            ]
        })
        .collect();
    ctx.out.table(&["type", "name", "value", "purpose", "found"], &rows);
    if added {
        ctx.out.note(&format!(
            "The certificate is issued once the records are found. `{bin} domains verify {host}` checks now; \
             `{bin} domains show {host}` shows the state.",
            bin = brand::BIN_NAME,
            host = display(&d.hostname)
        ));
    }
}

/// A lower-case DNS name with at least two labels.
fn is_hostname(name: &str) -> bool {
    name.len() <= 253
        && name.contains('.')
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostnames() {
        for ok in ["shop.example.com", "xn--bcher-kva.example", "a-1.b.co"] {
            assert!(is_hostname(ok), "{ok}");
        }
        for bad in [
            "",
            "localhost",
            "*.example.com",
            "Shop.example.com",
            "https://shop.example.com",
            "a..b",
            "shop.example.com/x",
            "-a.example.com",
            "a_b.example.com",
            "shop.example.com.",
        ] {
            assert!(!is_hostname(bad), "{bad}");
        }
    }
}
