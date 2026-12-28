//! `services ...` and `cron ...`: definitions belong to the project, what runs
//! belongs to the environment (`contract/compute.md`, "Services").

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use super::Ctx;
use super::deploy::{find_service, label, target};
use crate::api::compute::RuntimeUpdate;
use crate::api::models::{Service, ServiceRuntime};
use crate::api::{Change, Client};
use crate::brand::BIN_NAME;
use crate::cli::{CronCmd, ServicesCmd};
use crate::deploy::is_service_name;
use crate::error::{Error, Exit, Result};
use crate::output::{format_bytes, short_time};
use crate::prompt;
use crate::sanitize::display;
use crate::timeutil::format_duration;

pub fn run(ctx: &Ctx, cmd: ServicesCmd) -> Result<Exit> {
    // Local checks first: nothing is sent for a bad argument.
    match &cmd {
        ServicesCmd::Create { name, .. } if !is_service_name(name) => {
            return Err(Error::usage(
                "a service name is a lowercase letter followed by up to 19 lowercase letters, digits or dashes",
            ));
        }
        ServicesCmd::Scale { replicas: None, cpu: None, memory: None, sleep_after: None, public: None, .. } => {
            return Err(Error::usage("nothing to change: pass --replicas, --cpu, --memory, --sleep-after or --public"));
        }
        ServicesCmd::Update { root: None, config: None, .. } => {
            return Err(Error::usage("nothing to change: pass --root or --config"));
        }
        ServicesCmd::Delete { confirm: None, .. } if !prompt::interactive() => {
            return Err(Error::usage("pass --confirm <service name> to delete without a prompt"));
        }
        ServicesCmd::Remove { yes: false, .. } if !prompt::interactive() => {
            return Err(Error::usage("pass --yes to remove without a prompt"));
        }
        _ => {}
    }
    let config = match &cmd {
        ServicesCmd::Create { config: Some(text), .. } | ServicesCmd::Update { config: Some(text), .. } => {
            Some(parse_config(text)?)
        }
        _ => None,
    };
    let session = ctx.session()?;
    let client = &session.client;
    let resolver = session.resolver();
    let project = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    match cmd {
        ServicesCmd::List { definitions: true } => {
            let services = client.project_services(&project.id)?;
            ctx.show(&services, |list| {
                let rows: Vec<Vec<String>> = list
                    .data
                    .iter()
                    .map(|s| {
                        vec![s.name.clone(), s.kind.clone(), s.root.clone(), s.id.clone(), short_time(&s.updated_at)]
                    })
                    .collect();
                ctx.out.table(&["name", "kind", "root", "id", "updated"], &rows);
            });
        }
        ServicesCmd::Create { name, kind, root, .. } => {
            let mut body = Map::new();
            body.insert("name".to_owned(), json!(name));
            body.insert("kind".to_owned(), json!(kind.as_str()));
            if let Some(root) = root {
                body.insert("root".to_owned(), json!(root));
            }
            if let Some(config) = config {
                body.insert("config".to_owned(), config);
            }
            match client.create_service(&project.id, &Value::Object(body), ctx.reason())? {
                Change::Applied(service) => ctx.show(&service, |s| {
                    ctx.out.success(&format!("Created {} service {} ({})", display(&s.kind), display(&s.name), s.id));
                    ctx.out.note(&format!("It runs after the next deployment: `{BIN_NAME} deploy`."));
                }),
                Change::Held(approval) => {
                    ctx.out.held(&approval);
                    return Ok(Exit::HeldForApproval);
                }
            }
        }
        ServicesCmd::Update { name, root, .. } => {
            let service = definition(client, &project.id, &name)?;
            let mut body = Map::new();
            if let Some(root) = root {
                body.insert("root".to_owned(), json!(root));
            }
            if let Some(config) = config {
                body.insert("config".to_owned(), config);
            }
            match client.update_service(&service.id, &Value::Object(body), ctx.reason())? {
                Change::Applied(updated) => ctx.show(&updated, |s| {
                    ctx.out.success(&format!("Updated service {}", display(&s.name)));
                    ctx.out.note("The change applies with the next deployment.");
                }),
                Change::Held(approval) => {
                    ctx.out.held(&approval);
                    return Ok(Exit::HeldForApproval);
                }
            }
        }
        ServicesCmd::Delete { name, confirm } => {
            let service = definition(client, &project.id, &name)?;
            let confirm = match confirm {
                Some(confirm) => confirm,
                None => prompt::line(&format!(
                    "This deletes service {} from every environment. Type its name to confirm: ",
                    display(&service.name)
                ))?,
            };
            if confirm != service.name {
                return Err(Error::usage("the name does not match; nothing was deleted"));
            }
            client.delete_service(&service.id, &confirm, ctx.reason()).map_err(|e| {
                e.with_hint_for("forbidden", "Deleting a service is reserved for humans in the dashboard. A token can stop it in one environment: `services remove`.")
            })?;
            if !ctx.out.is_json() {
                ctx.out.success(&format!("Deleted service {}", display(&service.name)));
            }
        }
        in_environment => {
            let env = resolver.environment(&project, ctx.global.env.as_deref())?;
            return on_environment(ctx, client, &label(&project, &env), &env.id, in_environment);
        }
    }
    Ok(Exit::Ok)
}

fn on_environment(ctx: &Ctx, client: &Client, label: &str, env_id: &str, cmd: ServicesCmd) -> Result<Exit> {
    match cmd {
        ServicesCmd::List { .. } => {
            let services = client.environment_services(env_id)?;
            ctx.show(&services, |list| {
                let mut columns = vec!["name", "kind", "status", "replicas", "cpu", "memory", "tier", "url"];
                let mut rows: Vec<Vec<String>> = list.data.iter().map(runtime_row).collect();
                if list.data.iter().any(|s| s.addon.is_some()) {
                    columns.insert(1, "add-on");
                    for (row, s) in rows.iter_mut().zip(&list.data) {
                        row.insert(1, s.addon.as_ref().map(|addon| addon.name.clone()).unwrap_or_default());
                    }
                }
                ctx.out.table(&columns, &rows);
                for note in list.data.iter().filter_map(lost_note) {
                    ctx.out.note(&note);
                }
            });
        }
        ServicesCmd::Show { name } => {
            let services = client.environment_services(env_id)?;
            let index = services.value.data.iter().position(|s| s.service_name == name || s.service_id == name);
            let Some(index) = index else {
                return Err(Error::not_found(format!("service {name:?} not found in {label}")));
            };
            if ctx.out.is_json() {
                ctx.out.json_value(&services.raw["data"][index]);
            } else {
                let s = &services.value.data[index];
                ctx.out.fields(&runtime_fields(s));
                if !s.instances.is_empty() {
                    let rows: Vec<Vec<String>> = s
                        .instances
                        .iter()
                        .map(|i| {
                            vec![
                                i.id.clone(),
                                i.state.clone(),
                                i.healthy.map_or_else(String::new, |h| if h { "yes" } else { "no" }.to_owned()),
                                i.restarts.to_string(),
                                i.memory_bytes.map(format_bytes).unwrap_or_default(),
                                i.started_at.as_deref().map(short_time).unwrap_or_default(),
                                i.last_exit.clone().unwrap_or_default(),
                            ]
                        })
                        .collect();
                    ctx.out
                        .table(&["instance", "state", "healthy", "restarts", "memory", "started", "last exit"], &rows);
                }
            }
        }
        ServicesCmd::Remove { name, yes } => {
            let service = find_service(client, env_id, &name)?;
            if !yes
                && !prompt::confirm(&format!("Stop running {} in {}?", display(&service.service_name), display(label)))?
            {
                return Err(Error::usage("cancelled; nothing was removed"));
            }
            match client.remove_service(env_id, &service.service_id, ctx.reason())? {
                Change::Applied(()) => {
                    if !ctx.out.is_json() {
                        ctx.out.success(&format!(
                            "{} no longer runs in {}",
                            display(&service.service_name),
                            display(label)
                        ));
                    }
                }
                Change::Held(approval) => {
                    ctx.out.held(&approval);
                    return Ok(Exit::HeldForApproval);
                }
            }
        }
        ServicesCmd::Restart { names, empty_disks } => {
            let ids = if names.is_empty() {
                Vec::new()
            } else {
                let services = client.environment_services(env_id)?.value.data;
                let mut ids = Vec::new();
                let mut of = BTreeSet::new();
                for name in &names {
                    let found = services.iter().find(|s| &s.service_name == name || &s.service_id == name);
                    let Some(found) = found else {
                        return Err(Error::not_found(format!("service {name:?} not found in {label}")));
                    };
                    ids.push(found.service_id.clone());
                    of.insert(found.addon.as_ref().map(|addon| addon.name.as_str()));
                }
                if of.len() > 1 {
                    return Err(Error::usage("an add-on restarts alone: name its services without others"));
                }
                ids
            };
            client
                .restart(env_id, &ids, empty_disks, ctx.reason())
                .map_err(|e| e.with_hint_for("disks_lost", "With --empty-disks it starts with empty ones."))?;
            if !ctx.out.is_json() {
                let what = if names.is_empty() { "every service".to_owned() } else { display(&names.join(", ")) };
                ctx.out.success(&format!("Restarting {what} in {}", display(label)));
            }
        }
        ServicesCmd::Scale { name, replicas, cpu, memory, sleep_after, public } => {
            let service = find_service(client, env_id, &name)?;
            let update = RuntimeUpdate {
                replicas,
                cpu_millis: cpu,
                memory_bytes: memory,
                sleep_after_s: sleep_after.map(|s| s.0),
                public,
            };
            let current = (service.resources.cpu_millis > 0 && service.resources.memory_bytes > 0)
                .then_some((service.resources.cpu_millis, service.resources.memory_bytes));
            let body = update.body(current)?;
            match client.update_service_runtime(env_id, &service.service_id, &body, ctx.reason())? {
                Change::Applied(runtime) => ctx.show(&runtime, |s| {
                    ctx.out.success(&format!("Updated {} in {}", display(&s.service_name), display(label)));
                    ctx.out.fields(&runtime_fields(s));
                }),
                Change::Held(approval) => {
                    ctx.out.held(&approval);
                    return Ok(Exit::HeldForApproval);
                }
            }
        }
        ServicesCmd::Create { .. } | ServicesCmd::Update { .. } | ServicesCmd::Delete { .. } => {}
    }
    Ok(Exit::Ok)
}

pub fn cron(ctx: &Ctx, cmd: CronCmd) -> Result<Exit> {
    let session = ctx.session()?;
    let client = &session.client;
    let (project, env) = target(ctx, &session)?;
    match cmd {
        CronCmd::Runs { name } => {
            let service = cron_service(client, &env.id, &name)?;
            let runs = client.cron_runs(&env.id, &service.service_id)?;
            ctx.show(&runs, |list| {
                let rows: Vec<Vec<String>> = list
                    .data
                    .iter()
                    .map(|r| {
                        vec![
                            short_time(&r.scheduled_for),
                            r.state.clone(),
                            r.exit_code.map(|c| c.to_string()).unwrap_or_default(),
                            r.trigger.clone(),
                            r.started_at.as_deref().map(short_time).unwrap_or_default(),
                            r.finished_at.as_deref().map(short_time).unwrap_or_default(),
                        ]
                    })
                    .collect();
                ctx.out.table(&["scheduled", "state", "exit", "trigger", "started", "finished"], &rows);
            });
        }
        CronCmd::Run { name } => {
            let service = cron_service(client, &env.id, &name)?;
            match client.run_cron(&env.id, &service.service_id, ctx.reason())? {
                Change::Applied(()) => {
                    if !ctx.out.is_json() {
                        ctx.out.success(&format!(
                            "Started a run of {} in {}",
                            display(&service.service_name),
                            display(&label(&project, &env))
                        ));
                        ctx.out.note(&format!(
                            "`{bin} cron runs {name}` shows how it ended; `{bin} logs --service {name}` its output.",
                            bin = BIN_NAME,
                            name = display(&service.service_name)
                        ));
                    }
                }
                Change::Held(approval) => {
                    ctx.out.held(&approval);
                    return Ok(Exit::HeldForApproval);
                }
            }
        }
    }
    Ok(Exit::Ok)
}

fn cron_service(client: &Client, env_id: &str, name: &str) -> Result<ServiceRuntime> {
    let service = find_service(client, env_id, name)?;
    if !service.kind.is_empty() && service.kind != "cron" {
        return Err(Error::usage(format!("{name} is a {} service, not a cron service", service.kind)));
    }
    Ok(service)
}

fn definition(client: &Client, project_id: &str, name: &str) -> Result<Service> {
    let services = client.project_services(project_id)?.value.data;
    services
        .into_iter()
        .find(|s| s.name == name || s.id == name)
        .ok_or_else(|| Error::not_found(format!("the project has no service {name:?}")))
}

/// `--config`: a JSON object, sent as `ServiceConfig`.
fn parse_config(text: &str) -> Result<Value> {
    match serde_json::from_str::<Value>(text) {
        Ok(value @ Value::Object(_)) => Ok(value),
        Ok(_) => {
            Err(Error::usage("--config takes a JSON object, e.g. '{\"start\": \"node server.js\", \"port\": 8080}'"))
        }
        Err(e) => Err(Error::usage(format!("--config is not valid JSON: {e}"))),
    }
}

fn cpu_text(millis: u64) -> String {
    if millis == 0 { String::new() } else { format!("{millis}m") }
}

fn memory_text(bytes: u64) -> String {
    if bytes == 0 { String::new() } else { format_bytes(bytes) }
}

fn status_text(s: &ServiceRuntime) -> String {
    match &s.status_message {
        Some(message) => format!("{} ({message})", s.status),
        None if s.ended => "done".to_owned(),
        None => s.status.clone(),
    }
}

/// What becomes of a service when a lost server took its image or its disks with it.
fn lost_note(s: &ServiceRuntime) -> Option<String> {
    let name = display(&s.service_name);
    let backups = match &s.addon {
        Some(addon) => format!("{BIN_NAME} addons backups {}", display(&addon.name)),
        None => format!("{BIN_NAME} disks backups"),
    };
    Some(match s.status_message.as_deref()? {
        "image_lost" => format!(
            "The image of {name} went with a lost server. `{BIN_NAME} deploy` builds it again, and brings back the \
             newest backup of its disks if it has some."
        ),
        "disk_lost" => format!(
            "The disks of {name} went with a lost server. It starts by itself when the newest backup of them is back; \
             `{backups}` shows how far that is."
        ),
        _ => return None,
    })
}

fn runtime_row(s: &ServiceRuntime) -> Vec<String> {
    let running = s.instances.iter().filter(|i| i.state == "running").count();
    vec![
        s.service_name.clone(),
        s.kind.clone(),
        status_text(s),
        if s.ended { String::new() } else { format!("{running}/{}", s.replicas) },
        cpu_text(s.resources.cpu_millis),
        memory_text(s.resources.memory_bytes),
        s.tier.clone(),
        s.url.clone().unwrap_or_default(),
    ]
}

fn runtime_fields(s: &ServiceRuntime) -> Vec<(&'static str, String)> {
    let mut fields = vec![
        ("Service", s.service_name.clone()),
        ("Id", s.service_id.clone()),
        ("Kind", s.kind.clone()),
        ("Status", status_text(s)),
        ("Tier", s.tier.clone()),
    ];
    if let Some(addon) = &s.addon {
        fields.push(("Add-on", addon.name.clone()));
    }
    if let Some(url) = &s.url {
        fields.push(("URL", url.clone()));
    }
    if let Some(host) = &s.internal_host {
        fields.push(("Internal host", host.clone()));
    }
    fields.push(("Public", if s.public { "yes" } else { "no" }.to_owned()));
    fields.push(("Replicas", s.replicas.to_string()));
    fields.push(("CPU", cpu_text(s.resources.cpu_millis)));
    fields.push(("Memory", memory_text(s.resources.memory_bytes)));
    fields.push((
        "Sleeps after",
        s.sleep_after_s
            .map_or_else(|| "never".to_owned(), |secs| format_duration(std::time::Duration::from_secs(secs))),
    ));
    if let Some(image) = &s.image {
        fields.push(("Image", image.clone()));
    }
    if let Some(deployment) = &s.deployment_id {
        fields.push(("Deployment", deployment.clone()));
    }
    if let Some(schedule) = &s.schedule {
        fields.push(("Schedule", format!("{schedule} (UTC)")));
    }
    if let Some(next) = &s.next_run_at {
        fields.push(("Next run", short_time(next)));
    }
    if let Some(run) = &s.last_run {
        let exit = run.exit_code.map(|c| format!(", exit {c}")).unwrap_or_default();
        fields.push(("Last run", format!("{} {}{exit}", short_time(&run.scheduled_for), run.state)));
    }
    if let Some(at) = &s.last_request_at {
        fields.push(("Last request", short_time(at)));
    }
    if s.config_stale {
        fields.push(("Note", "the definition changed since the last deployment; deploy to apply it".to_owned()));
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_must_be_an_object() {
        assert_eq!(parse_config(r#"{"port": 3000}"#).unwrap(), json!({"port": 3000}));
        assert!(parse_config("[]").is_err());
        assert!(parse_config("{port: 3000}").unwrap_err().to_string().contains("not valid JSON"));
    }

    #[test]
    fn runtime_rendering() {
        let s: ServiceRuntime = serde_json::from_value(json!({
            "service_id": "s", "service_name": "web", "kind": "web", "tier": "free", "status": "failed",
            "status_message": "crash_loop", "url": "https://web-p4k9x2m7qa.apps.example.com", "replicas": 2,
            "resources": {"cpu_millis": 250, "memory_bytes": 268_435_456}, "sleep_after_s": 300, "public": true,
            "instances": [{"id": "i1", "state": "running"}, {"id": "i2", "state": "failed"}]}))
        .unwrap();
        assert_eq!(
            runtime_row(&s),
            [
                "web",
                "web",
                "failed (crash_loop)",
                "1/2",
                "250m",
                "256.0 MiB",
                "free",
                "https://web-p4k9x2m7qa.apps.example.com"
            ]
        );
        let fields = runtime_fields(&s);
        assert!(fields.contains(&("Sleeps after", "5m".to_owned())), "{fields:?}");
        let bare: ServiceRuntime = serde_json::from_value(json!({"service_id": "s", "service_name": "jobs"})).unwrap();
        assert!(runtime_fields(&bare).contains(&("Sleeps after", "never".to_owned())));
        assert_eq!(runtime_row(&bare)[3..6], ["0/0".to_owned(), String::new(), String::new()]);
        let done: ServiceRuntime = serde_json::from_value(json!({"service_id": "s", "service_name": "setup",
            "kind": "worker", "status": "stopped", "ended": true, "replicas": 1}))
        .unwrap();
        assert_eq!(runtime_row(&done)[2..4], ["done".to_owned(), String::new()]);
    }
}
