//! What the commands and the MCP tools of the app store share: searching the catalogue, and the words for what a check
//! found. Everything here that comes from an app or a compose file was written by strangers.

pub mod addons;
pub mod backups;
pub mod source;

use std::collections::BTreeSet;

use serde_json::Value;

use crate::api::apps::{
    App, AppCheck, AppDatabase, AppList, AppPort, AppSource, AppSummary, AppVariable, Finding, ProjectApp, Question,
};
use crate::api::{Client, Json};
use crate::apps::source::Asked;
use crate::brand;
use crate::error::{Error, Result};
use crate::output::format_bytes;
use crate::sanitize::display;

/// The apps that have every word somewhere, those with the words in their names first. `only_addons`: those that can be
/// added to a project.
pub fn search(list: Json<AppList>, words: &[String], category: Option<&str>, only_addons: bool) -> Json<AppList> {
    let words: Vec<String> = words.iter().flat_map(|w| w.split_whitespace()).map(str::to_lowercase).collect();
    let Json { value, mut raw } = list;
    let raws = raw.get_mut("data").and_then(Value::as_array_mut).map(std::mem::take).unwrap_or_default();
    let mut found: Vec<(bool, AppSummary, Value)> = Vec::new();
    for (app, raw) in value.data.into_iter().zip(raws) {
        let name = format!("{}\n{}", app.slug, app.name).to_lowercase();
        let all = format!("{name}\n{}\n{}\n{}", app.description, app.category, app.tags.join("\n")).to_lowercase();
        let category = category.is_none_or(|c| app.category.eq_ignore_ascii_case(c));
        if category && words.iter().all(|w| all.contains(w)) && (!only_addons || !app.gives.is_empty()) {
            found.push((!words.iter().all(|w| name.contains(w)), app, raw));
        }
    }
    // The order of the catalogue stays among equals.
    found.sort_by_key(|(elsewhere, ..)| *elsewhere);
    let (data, raws) = found.into_iter().map(|(_, app, raw)| (app, raw)).unzip();
    if let Some(object) = raw.as_object_mut() {
        object.insert("data".to_owned(), Value::Array(raws));
    }
    Json { value: AppList { data }, raw }
}

/// One app of the catalogue. For a name that it does not have, those that somebody may have meant.
pub fn find(client: &Client, slug: &str) -> Result<Json<App>> {
    match client.app(slug) {
        Err(Error::Api(api)) if api.status == 404 => {
            // A server without an app store says so here.
            let near = near(&client.apps()?.value.data, slug);
            let meant = if near.is_empty() { String::new() } else { format!(" Did you mean {}?", near.join(", ")) };
            Err(Error::not_found(format!(
                "the catalogue has no app {slug:?}.{meant} `{} apps` lists them",
                brand::BIN_NAME
            )))
        }
        answer => answer,
    }
}

fn near(apps: &[AppSummary], slug: &str) -> Vec<String> {
    let start = |text: &str| text.chars().take(3).collect::<String>();
    let close = |app: &&AppSummary| {
        app.slug.contains(slug) || slug.contains(&*app.slug) || (slug.len() > 2 && start(&app.slug) == start(slug))
    };
    apps.iter().filter(close).take(5).map(|app| display(&app.slug)).collect()
}

/// What an install would create, or adding something to a project, a line for each thing.
pub fn plan_lines(check: &AppCheck, file: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for service in &check.services {
        let image = if service.built { "built from its code".to_owned() } else { display(&service.image) };
        if is_addon(check) {
            let job = if service.job { " (runs once, before the others)" } else { "" };
            lines.push(format!("service    {}  {image}{job}", display(&service.name)));
            continue;
        }
        let what = match check.web.iter().enumerate().find(|(_, web)| web.service == service.compose_name) {
            Some((0, web)) => format!("the web page, port {}", web.port),
            Some((_, web)) => format!("an address of its own, port {}", web.port),
            None if service.job => "runs once, before the others".to_owned(),
            None => "inside of the app only".to_owned(),
        };
        lines.push(format!("service    {}  {image} ({what})", display(&service.compose_name)));
    }
    lines.extend(addons::given_lines(&check.gives, &check.names));
    lines.extend(check.databases.iter().map(|db| format!("database   {}", display(&database_text(db)))));
    for volume in &check.volumes {
        lines.push(format!("disk       {}  {}", display(&volume.name), display(&volume.services.join(", "))));
    }
    for release in &check.release {
        let service = display(&release.service);
        lines.push(format!("release    {service}  {} (once, before {service} starts)", display(&release.command)));
    }
    let memory = match (check.memory_mb, check.memory_free_mb) {
        (Some(needs), Some(free)) => Some(format!("{needs} MB; the server has {free} MB free")),
        (Some(needs), None) => Some(format!("{needs} MB")),
        (None, Some(free)) => Some(format!("the file does not say; the server has {free} MB free")),
        (None, None) => None,
    };
    lines.extend(memory.map(|text| format!("memory     {text}")));
    lines.extend(check.download_bytes.map(|bytes| format!("download   {} at most", format_bytes(bytes))));
    lines.extend(check.notes.iter().map(|note| format!("note       {}", finding_line(note, file))));
    lines
}

/// Whether it is about something that is added to a project: that has a name there.
pub fn is_addon(check: &AppCheck) -> bool {
    !check.name.is_empty()
}

/// `db  a database on the Postgres that …`.
pub fn database_text(database: &AppDatabase) -> String {
    let place = if database.shared {
        "a database on the Postgres that the workspace's apps share"
    } else {
        match database.reason.as_deref() {
            Some("not_manageable") => "a container of its own (not a plain Postgres)",
            Some("same_login") => "a container of its own (another one has the same user and database)",
            Some("databases_off") => "a container of its own (databases are off on this server)",
            _ => "a container of its own",
        }
    };
    format!("{}  {place}", database.service)
}

/// What can be answered or changed, a line for each name.
pub fn question_lines(questions: &[Question], variables: &[AppVariable], answered: &BTreeSet<String>) -> Vec<String> {
    let mut lines: Vec<String> = questions
        .iter()
        .map(|question| {
            let state = if answered.contains(&question.name) {
                "answered"
            } else if question.generated {
                "made"
            } else if question.optional || question.default.is_some() {
                "optional"
            } else {
                "needed"
            };
            format!("{state:<11}{}", question_text(question))
        })
        .collect();
    let default = |text: &str| if text.is_empty() { "empty".to_owned() } else { display(text) };
    lines.extend(variables.iter().map(|v| format!("default    {}: {}", display(&v.name), default(&v.default))));
    lines
}

/// `ADMIN_EMAIL: E-mail of the first account (email)`.
pub fn question_text(question: &Question) -> String {
    question_with(question, "default")
}

/// `default`: how the answer is called that it has when nobody gives one.
fn question_with(question: &Question, default: &str) -> String {
    let mut more = Vec::new();
    match question.kind.as_str() {
        "" | "text" => {}
        "choice" => more.push(format!("one of {}", display(&question.choices.join(", ")))),
        kind => more.push(display(kind)),
    }
    if let Some(text) = question.default.as_deref().filter(|text| !text.is_empty()) {
        more.push(format!("{default} {}", display(text)));
    }
    let more = if more.is_empty() { String::new() } else { format!(" ({})", more.join("; ")) };
    let label = if question.label.is_empty() { &question.name } else { &question.label };
    format!("{}: {}{more}", display(&question.name), display(label))
}

/// `docker-compose.yml:12:5  db.devices: …`: where it is, what it is about, and what the server says.
pub fn finding_line(finding: &Finding, file: &str) -> String {
    let place = match (finding.line, finding.column) {
        (Some(line), Some(column)) => format!("{file}:{line}:{column}  "),
        (Some(line), None) => format!("{file}:{line}  "),
        (None, _) => String::new(),
    };
    let about =
        [finding.service.as_deref(), finding.key.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(".");
    let about = if about.is_empty() { about } else { format!("{about}: ") };
    format!("{}{}{}", display(&place), display(&about), display(&finding.message))
}

/// What an update deploys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    /// Nothing: there is nothing newer, and nobody wants anything else of it.
    UpToDate,
    /// The newest version of this app of the catalogue.
    Newest(String),
    /// A changed compose file.
    File,
    /// The compose file that the server has. Nobody here knows its text.
    Same,
}

pub fn update(app: &ProjectApp, asked: &Asked, again: bool) -> Result<Update> {
    if let Some(file) = &app.file {
        return Err(Error::usage(format!(
            "this app is from {} in the project's repository: a push updates it, or `{} deploy`",
            display(file),
            brand::BIN_NAME
        )));
    }
    let file = asked.source.compose.is_some();
    let wanted = again || !asked.source.values.is_empty();
    match &app.slug {
        Some(_) if file => Err(Error::usage(
            "this app is from the app store, and an update takes its newest version: a compose file of your own is another \
             project",
        )),
        None if file => Ok(Update::File),
        Some(slug) if wanted || app.update.is_some() => Ok(Update::Newest(slug.clone())),
        Some(_) => Ok(Update::UpToDate),
        None if wanted => Ok(Update::Same),
        None => Err(Error::usage(
            "this app is from a compose file, not from the app store: pass the changed file, or `again` for the same one \
             once more",
        )),
    }
}

impl Update {
    /// The source as a check takes it: an update itself does not name the app again.
    pub fn source(&self, asked: &AppSource) -> AppSource {
        let slug = if let Self::Newest(slug) = self { Some(slug.clone()) } else { None };
        AppSource { slug, ..asked.clone() }
    }
}

/// Something that has to be answered before an install, and what the server says about the answer so far.
#[derive(Clone, Debug)]
pub struct Needed {
    pub question: Question,
    pub message: String,
}

/// The questions that are open.
pub fn needed(check: &AppCheck) -> Vec<Needed> {
    let open = check.errors.iter().filter(|e| e.code == "needs_answer");
    open.filter_map(|error| {
        let name = error.key.as_deref()?.strip_prefix("values.")?;
        let known = check.questions.iter().find(|q| q.name == name).cloned();
        let question = known.unwrap_or_else(|| Question { name: name.to_owned(), ..Question::default() });
        Some(Needed { question, message: error.message.clone() })
    })
    .collect()
}

/// The other questions.
pub fn settled(check: &AppCheck) -> Vec<Question> {
    let open: BTreeSet<String> = needed(check).into_iter().map(|needed| needed.question.name).collect();
    check.questions.iter().filter(|q| !open.contains(&q.name)).cloned().collect()
}

/// Nothing says which service is the web page: what it could be.
pub fn web_open(check: &AppCheck) -> Option<&[AppPort]> {
    let open = check.errors.iter().any(|e| e.code == "needs_answer" && e.key.as_deref() == Some("web"));
    open.then_some(check.web_choices.as_slice())
}

/// Answers are all that stands in the way of an install.
pub fn only_answers_missing(check: &AppCheck) -> bool {
    !check.errors.is_empty() && check.errors.iter().all(|e| e.code == "needs_answer")
}

/// What stands in the way of an install, a line for each.
pub fn open_lines(check: &AppCheck, file: &str) -> Vec<String> {
    let mut lines: Vec<String> = needed(check)
        .iter()
        .map(|needed| format!("needed     {}. {}", question_text(&needed.question), display(&needed.message)))
        .collect();
    if let Some(choices) = web_open(check) {
        lines.push(match choices {
            [] => "needed     the service and port of the web page".to_owned(),
            choices => format!("needed     the web page: {}", ports_text(choices)),
        });
    }
    let others = check.errors.iter().filter(|e| e.code != "needs_answer");
    lines.extend(others.map(|e| format!("error      {}", finding_line(e, file))));
    lines
}

/// `app:3000, admin:8080`.
pub fn ports_text(ports: &[AppPort]) -> String {
    display(&ports.iter().map(|p| format!("{}:{}", p.service, p.port)).collect::<Vec<_>>().join(", "))
}

/// What the file builds, or a file that it mounts, is beside it: whoever sends its text alone cannot have them.
fn is_beside(finding: &Finding) -> bool {
    matches!(finding.code.as_str(), "build_not_here" | "file_not_here")
}

/// The file needs the repository around it.
pub fn needs_its_code(findings: &[Finding]) -> bool {
    findings.iter().any(is_beside)
}

/// The findings of a refusal.
pub fn findings(error: &Error) -> Vec<Finding> {
    let Error::Api(api) = error else { return Vec::new() };
    let findings = api.raw.get("findings").cloned().unwrap_or(Value::Null);
    serde_json::from_value(findings).unwrap_or_default()
}

/// What a refusal says about the file and the answers, a line for each.
pub fn refusal_lines(error: &Error, file: &str) -> Vec<String> {
    let Error::Api(api) = error else { return Vec::new() };
    let mut lines: Vec<String> = findings(error).iter().map(|finding| finding_line(finding, file)).collect();
    for error in &api.problem.errors {
        let field = error.field.strip_prefix("source.").unwrap_or(&error.field);
        let Some((of, name)) = field.split_once('.') else { continue };
        let name = display(name);
        lines.push(match (of, error.code.as_str()) {
            ("variables" | "names", "taken") => format!("{name}: another variable of the environment has this name"),
            ("variables", "unknown") => format!("{name}: it gives no such variable"),
            ("names", "unknown") => format!("{name}: its address has no such part"),
            ("names", "invalid_value") => {
                format!("{name}: a part is host, port, user, password, name, url, direct_url or type:WORD")
            }
            ("variables" | "names", _) => format!("{name}: a variable cannot have this name"),
            ("values", "required") => format!("{name} needs an answer: --set {name}=…"),
            ("values", "unknown") => format!("{name}: the compose file has no such name"),
            ("values", "not_allowed") => format!("{name} is set already, and this does not change it"),
            ("values", _) => format!("{name}: the answer has not the form that is asked for"),
            _ => continue,
        });
    }
    lines
}

/// A refusal with these lines under it, for people.
pub fn explained(error: Error, file: &str) -> Error {
    let lines = refusal_lines(&error, file);
    error.with_context((!lines.is_empty()).then(|| lines.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::apps::AppUpdate;
    use serde_json::json;

    fn list() -> Json<AppList> {
        let app = |slug: &str, name: &str, description: &str, category: &str, tags: Value| {
            json!({"slug": slug, "name": name, "description": description, "category": category, "tags": tags,
                   "logo_url": "/x"})
        };
        let raw = json!({"generated_at": "2026-12-26T14:11:02Z", "data": [
            app("n8n", "n8n", "Workflows that connect your apps.", "automation", json!(["workflow"])),
            app("umami", "Umami", "Website statistics without cookies.", "analytics", json!(["privacy"])),
            app("uptime-kuma", "Uptime Kuma", "Watches your websites.", "monitoring", json!(["status page"])),
            app("statistics-for-strava", "Statistics for Strava", "Your sport.", "other", json!([]))]});
        Json { value: serde_json::from_value(raw.clone()).unwrap(), raw }
    }

    fn slugs(found: &Json<AppList>) -> Vec<&str> {
        let raw: Vec<&str> =
            found.raw["data"].as_array().unwrap().iter().map(|a| a["slug"].as_str().unwrap()).collect();
        assert_eq!(found.value.data.iter().map(|a| &*a.slug).collect::<Vec<_>>(), raw);
        assert_eq!(found.raw["generated_at"], "2026-12-26T14:11:02Z");
        raw
    }

    #[test]
    fn every_word_counts_and_names_come_first() {
        let words = |text: &str| vec![text.to_owned()];
        assert_eq!(slugs(&search(list(), &[], None, false)).len(), 4);
        assert_eq!(slugs(&search(list(), &words("STATISTICS"), None, false)), ["statistics-for-strava", "umami"]);
        assert_eq!(slugs(&search(list(), &words("website privacy"), None, false)), ["umami"]);
        assert_eq!(slugs(&search(list(), &words("website"), Some("Monitoring"), false)), ["uptime-kuma"]);
        assert!(slugs(&search(list(), &words("wiki"), None, false)).is_empty());
        // An older server does not say what can be added.
        assert!(slugs(&search(list(), &[], None, true)).is_empty());
        let mut some = list();
        some.value.data[1].gives = vec!["UMAMI_URL".to_owned()];
        assert_eq!(slugs(&search(some, &[], None, true)), ["umami"]);
    }

    #[test]
    fn a_name_that_is_almost_right() {
        let apps = list().value.data;
        assert_eq!(near(&apps, "uptime"), ["uptime-kuma"]);
        assert_eq!(near(&apps, "umani"), ["umami"]);
        assert!(near(&apps, "wordpress").is_empty());
    }

    fn check() -> AppCheck {
        serde_json::from_value(json!({
            "services": [
                {"compose_name": "app", "image": "ghcr.io/x/app:1\u{1b}[2J", "job": false},
                {"compose_name": "admin", "image": "ghcr.io/x/admin:1", "job": false},
                {"compose_name": "migrate", "image": "ghcr.io/x/app:1", "job": true},
                {"compose_name": "worker", "image": "ghcr.io/x/app:1", "job": false}],
            "volumes": [{"name": "data", "services": ["app", "worker"]}],
            "databases": [{"service": "db", "shared": true, "reason": null},
                          {"service": "geo", "shared": false, "reason": "not_manageable"}],
            "web": [{"service": "app", "port": 3000}, {"service": "admin", "port": 8080}],
            "questions": [
                {"name": "ADMIN_EMAIL", "label": "E-mail of the first account", "type": "email"},
                {"name": "DB_PASSWORD", "label": "DB_PASSWORD", "type": "secret", "optional": true, "generated": true},
                {"name": "THEME", "label": "Look", "type": "choice", "choices": ["dark", "light"], "default": "dark"}],
            "variables": [{"name": "TZ", "default": "UTC"}, {"name": "PREFIX", "default": ""}],
            "notes": [{"service": "app", "key": "restart", "line": 7, "column": 5, "code": "not_followed",
                       "message": "Every service is started again"}],
            "errors": [{"key": "values.ADMIN_EMAIL", "code": "needs_answer", "message": "This needs an answer"},
                       {"key": "web", "code": "needs_answer", "message": "Which one?"}],
            "web_choices": [{"service": "app", "port": 3000}, {"service": "admin", "port": 8080}],
            "memory_mb": 300, "memory_free_mb": 1204, "download_bytes": 191_260_262}))
        .unwrap()
    }

    #[test]
    fn a_check_in_words() {
        assert_eq!(
            plan_lines(&check(), "docker-compose.yml"),
            [
                "service    app  ghcr.io/x/app:1\\u{1b}[2J (the web page, port 3000)",
                "service    admin  ghcr.io/x/admin:1 (an address of its own, port 8080)",
                "service    migrate  ghcr.io/x/app:1 (runs once, before the others)",
                "service    worker  ghcr.io/x/app:1 (inside of the app only)",
                "database   db  a database on the Postgres that the workspace's apps share",
                "database   geo  a container of its own (not a plain Postgres)",
                "disk       data  app, worker",
                "memory     300 MB; the server has 1204 MB free",
                "download   182.4 MiB at most",
                "note       docker-compose.yml:7:5  app.restart: Every service is started again",
            ]
        );
        let check = check();
        let answered = ["THEME".to_owned()].into();
        assert_eq!(
            question_lines(&check.questions, &check.variables, &answered),
            [
                "needed     ADMIN_EMAIL: E-mail of the first account (email)",
                "made       DB_PASSWORD: DB_PASSWORD (secret)",
                "answered   THEME: Look (one of dark, light; default dark)",
                "default    TZ: UTC",
                "default    PREFIX: empty",
            ]
        );
        assert_eq!(settled(&check).iter().map(|q| &*q.name).collect::<Vec<_>>(), ["DB_PASSWORD", "THEME"]);
    }

    #[test]
    fn what_is_open_before_an_install() {
        let check = check();
        let open = needed(&check);
        assert_eq!((open.len(), open[0].question.kind.as_str()), (1, "email"));
        assert_eq!(web_open(&check).map(ports_text).as_deref(), Some("app:3000, admin:8080"));
        assert!(only_answers_missing(&check) && web_open(&AppCheck::default()).is_none());
        assert_eq!(
            open_lines(&check, "f"),
            [
                "needed     ADMIN_EMAIL: E-mail of the first account (email). This needs an answer",
                "needed     the web page: app:3000, admin:8080",
            ]
        );
        let privileged = Finding {
            service: Some("db".into()),
            key: Some("privileged".into()),
            code: "privileged".into(),
            message: "Not here".into(),
            ..Finding::default()
        };
        let check = AppCheck { errors: vec![privileged], ..check };
        assert!(!only_answers_missing(&check) && !only_answers_missing(&AppCheck::default()));
        assert_eq!(open_lines(&check, "f"), ["error      db.privileged: Not here"]);
    }

    #[test]
    fn what_an_update_deploys() {
        let mut app = ProjectApp { slug: Some("umami".into()), ..ProjectApp::default() };
        let mut asked = Asked::installed();
        assert_eq!(update(&app, &asked, false).unwrap(), Update::UpToDate);
        let newest = Update::Newest("umami".into());
        assert_eq!(update(&app, &asked, true).unwrap(), newest);
        assert_eq!(newest.source(&asked.source).slug.as_deref(), Some("umami"));
        app.update = Some(AppUpdate::default());
        assert_eq!(update(&app, &asked, false).unwrap(), newest);

        let own = ProjectApp::default();
        assert!(update(&own, &asked, false).is_err());
        assert_eq!(update(&own, &asked, true).unwrap(), Update::Same);
        asked.set("TZ", "UTC").unwrap();
        assert_eq!(update(&own, &asked, false).unwrap(), Update::Same);
        app.update = None;
        assert_eq!(update(&app, &asked, false).unwrap(), newest, "an answer that changes");

        let file = Asked::text("services: {}".into()).unwrap();
        assert_eq!(update(&own, &file, false).unwrap(), Update::File);
        assert!(Update::File.source(&file.source).slug.is_none());
        assert!(update(&app, &file, true).is_err(), "it would no longer be the app of the store");
    }

    #[test]
    fn a_refusal_says_where_and_what() {
        let body = json!({"title": "Unprocessable Entity", "status": 422, "code": "compose_not_supported", "findings": [
            {"service": "db", "key": "devices", "line": 12, "column": 5, "code": "privileged", "message": "No devices"},
            {"service": null, "key": "settings.web[0].service", "line": null, "column": null, "code": "invalid",
             "message": "No service has this name"}]});
        let error = explained(Error::from_response(422, Some(body), None), "shop/docker-compose.yml");
        assert_eq!(
            error.context(),
            Some(
                "shop/docker-compose.yml:12:5  db.devices: No devices\nsettings.web[0].service: No service has this name"
            )
        );
        let body = json!({"status": 422, "code": "validation_failed", "errors": [
            {"field": "values.ADMIN_EMAIL", "code": "required"}, {"field": "values.PORT", "code": "invalid_format"},
            {"field": "values.X", "code": "unknown"}, {"field": "name", "code": "too_long"}]});
        let error = explained(Error::from_response(422, Some(body), None), "f");
        let context = error.context().unwrap();
        assert_eq!(context.lines().count(), 3);
        assert!(context.starts_with("ADMIN_EMAIL needs an answer: --set ADMIN_EMAIL=…"), "{context}");
        // Others stay as they are.
        assert!(explained(Error::from_response(404, None, None), "f").context().is_none());
    }
}
