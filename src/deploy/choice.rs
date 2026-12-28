//! What of a repository runs (`compute.md`, "Several apps in one repository"): a build that looked for one app has found
//! several, or a compose file. Somebody says which of the apps run, each as a service of its own, or that everything in
//! the file does.

use super::needs::{Reader, word};
use crate::api::models::{Deployment, FoundApp, FoundCompose};
use crate::brand::BIN_NAME;
use crate::sanitize::display;

/// The apps that there are to choose from.
pub fn apps(d: &Deployment) -> &[FoundApp] {
    d.choice.as_ref().map_or(&[], |choice| &choice.apps)
}

/// The compose file that can run in place of them.
pub fn compose(d: &Deployment) -> Option<&FoundCompose> {
    d.choice.as_ref()?.compose.as_ref()
}

/// Somebody has to say what runs.
pub fn is_open(d: &Deployment) -> bool {
    !apps(d).is_empty() || compose(d).is_some()
}

/// What somebody wants to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Picked {
    /// These apps.
    Apps(Vec<String>),
    /// Everything in this compose file.
    File(String),
}

/// The one that most people mean: the site, and not what is written about it.
pub fn likely(apps: &[FoundApp]) -> Option<&FoundApp> {
    let called = |name: &str| apps.iter().find(|app| app.name == name);
    let site = called("web").or_else(|| called("app")).or_else(|| called("www"));
    site.or_else(|| apps.iter().find(|app| app.name != "docs")).or_else(|| apps.first())
}

/// The question, with what Enter alone means.
pub fn question(d: &Deployment) -> String {
    match (compose(d), likely(apps(d))) {
        (Some(found), None) => format!("Run everything in {}? [Y/n] ", display(&found.file)),
        (Some(found), Some(_)) => format!("Which of them should run? [{}] ", display(&found.file)),
        (None, one) => {
            let name = one.map(|app| display(&app.name)).unwrap_or_default();
            format!("Which of them should run? [{name}] ")
        }
    }
}

/// What an answer to it says. `Ok(None)`: nothing should run. Err: why it says nothing, for whoever gave it.
pub fn picked(d: &Deployment, answer: &str) -> Result<Option<Picked>, String> {
    let words: Vec<&str> = answer.split([' ', ',', '\t']).filter(|word| !word.is_empty()).collect();
    let apps = apps(d);
    if let Some(found) = compose(d) {
        let whole = || Ok(Some(Picked::File(found.file.clone())));
        match words[..] {
            [] => return whole(),
            [word] if word == found.file => return whole(),
            [word] if apps.is_empty() => {
                return match word.to_ascii_lowercase().as_str() {
                    "y" | "yes" => whole(),
                    "n" | "no" => Ok(None),
                    _ => Err(format!("{:?} is neither yes nor no", display(word))),
                };
            }
            _ if words.contains(&found.file.as_str()) => {
                let file = display(&found.file);
                return Err(format!("{file} has everything in it already: name it alone, or some of the apps"));
            }
            _ => {}
        }
    }
    let mut names: Vec<String> = Vec::new();
    for word in words {
        if !apps.iter().any(|app| app.name == word) {
            return Err(format!("{:?} is none of them; a space stands between two names", display(word)));
        }
        if !names.iter().any(|name| name == word) {
            names.push(word.to_owned());
        }
    }
    if names.is_empty() {
        names.extend(likely(apps).map(|app| app.name.clone()));
    }
    Ok(Some(Picked::Apps(names)))
}

/// `web (Next.js, apps/web)`
pub fn text(app: &FoundApp) -> String {
    let made_with = app.framework.as_deref().filter(|_| app.kind != "worker");
    format!("{} ({}, {})", display(&app.name), display(made_with.unwrap_or(&app.kind)), display(&app.root))
}

/// `docker-compose.yml (vote, result, worker, redis, db)`, with what it starts by itself.
pub fn file_text(found: &FoundCompose) -> String {
    let started = found.services.iter().filter(|service| service.started);
    let names: Vec<String> = started.map(|service| display(&service.name)).collect();
    format!("{} ({})", display(&found.file), names.join(", "))
}

/// `oxa deploy --from-git`: the same code once more.
pub fn command(d: &Deployment) -> String {
    let git = if d.source.kind == "git" { " --from-git" } else { "" };
    format!("{BIN_NAME} deploy{git}")
}

/// How to say what runs.
pub fn hint(d: &Deployment, reader: Reader) -> Option<String> {
    let file = compose(d).map(|found| display(&found.file));
    let several = !apps(d).is_empty();
    Some(match reader {
        Reader::Person => {
            let deploy = command(d);
            let whole = file.map(|file| format!("`{deploy} --compose {}` runs everything in that file.", word(&file)));
            let one = if whole.is_some() { "one of the apps" } else { "one of them" };
            let some = format!("`{deploy} --app <name>` runs {one}, and one more with each other --app.");
            match (whole, several) {
                (Some(whole), true) => format!("{whole} {some}"),
                (Some(whole), false) => whole,
                (None, true) => some,
                (None, false) => return None,
            }
        }
        Reader::Agent => {
            let git = if d.source.kind == "git" { "from_git: true and " } else { "" };
            let whole = file.map(|file| {
                format!(
                    "`compose_file` \"{file}\" to run everything in that file, now and with every push. apps_check with \
                     `deployment` says first what that creates and what it asks for."
                )
            });
            let some = several.then_some(
                "`apps`, the names of those that should run. Each becomes a service of its own, and nothing has to change \
                 in the repository.",
            );
            let (found, how) = match (whole, some) {
                (Some(whole), Some(some)) => {
                    ("Several apps and a compose file are", format!("either {whole} Or with {git}{some}"))
                }
                (Some(whole), None) => ("Several services in a compose file are", whole),
                (None, Some(some)) => ("Several apps are", some.to_owned()),
                (None, None) => return None,
            };
            format!(
                "{found} in this repository: deployment.choice lists them. Call deploy_create with {git}{how} Ask the \
                 user where it is not clear what should run."
            )
        }
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn deployment(source: &str, choice: Value) -> Deployment {
        serde_json::from_value(json!({"id": "d", "status": "failed", "source": {"type": source}, "choice": choice}))
            .unwrap()
    }

    /// One that has found apps with these names, and the compose file.
    fn found(names: &[&str], file: Option<&str>) -> Deployment {
        let app = |name: &&str| json!({"name": name, "kind": "web", "root": format!("apps/{name}")});
        let apps: Vec<Value> = names.iter().map(app).collect();
        let services = json!([{"name": "vote", "built": true, "image": null, "started": true},
                              {"name": "seed", "built": true, "image": null, "started": false},
                              {"name": "redis", "built": false, "image": "redis:8", "started": true}]);
        let compose = file.map(|file| json!({"file": file, "services": services}));
        deployment("git", json!({"service_name": "web", "apps": apps, "compose": compose}))
    }

    #[test]
    fn a_line_says_what_an_app_is_and_where() {
        let app = |kind: &str, framework: Value| {
            let app = json!({"name": "web", "kind": kind, "root": "apps/web", "framework": framework, "build": null});
            text(&serde_json::from_value(app).unwrap())
        };
        assert_eq!(app("web", json!("Next.js")), "web (Next.js, apps/web)");
        assert_eq!(app("worker", json!("go")), "web (worker, apps/web)");
        assert_eq!(app("web", Value::Null), "web (web, apps/web)");
        assert!(!app("web", json!("\u{1b}[2J")).contains('\u{1b}'), "it is somebody else's text");
    }

    #[test]
    fn an_answer_names_some_of_them() {
        let of = |names: &[&str], answer: &str| picked(&found(names, None), answer);
        let names =
            |names: &[&str]| Ok(Some(Picked::Apps(names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>())));
        let all = ["admin", "docs", "web"];
        assert_eq!(of(&all, "docs web"), names(&["docs", "web"]));
        assert_eq!(of(&all, " web,docs,, web "), names(&["web", "docs"]));
        assert!(of(&all, "web shop").unwrap_err().starts_with("\"shop\" is none of them"));
        // Enter alone.
        assert_eq!(question(&found(&all, None)), "Which of them should run? [web] ");
        assert_eq!(of(&all, ""), names(&["web"]));
        assert_eq!(of(&["docs", "admin"], ""), names(&["admin"]));
        assert_eq!(of(&["docs"], ""), names(&["docs"]));
    }

    #[test]
    fn or_it_names_the_compose_file() {
        const FILE: &str = "docker-compose.yml";
        let file = || Ok(Some(Picked::File(FILE.to_owned())));
        let both = found(&["admin", "web"], Some(FILE));
        assert_eq!(question(&both), "Which of them should run? [docker-compose.yml] ");
        assert_eq!((picked(&both, ""), picked(&both, " docker-compose.yml ")), (file(), file()));
        assert_eq!(picked(&both, "web"), Ok(Some(Picked::Apps(vec!["web".to_owned()]))));
        assert!(picked(&both, "web docker-compose.yml").unwrap_err().contains("name it alone"));
        assert!(picked(&both, "yes").unwrap_err().contains("none of them"));

        let alone = found(&[], Some(FILE));
        assert_eq!(question(&alone), "Run everything in docker-compose.yml? [Y/n] ");
        for yes in ["", "y", "Yes", FILE] {
            assert_eq!(picked(&alone, yes), file(), "{yes:?}");
        }
        assert_eq!((picked(&alone, "n"), picked(&alone, "NO")), (Ok(None), Ok(None)));
        assert_eq!(picked(&alone, "vote"), Err("\"vote\" is neither yes nor no".to_owned()));
        assert_eq!(compose(&alone).map(file_text).as_deref(), Some("docker-compose.yml (vote, redis)"));
        assert!(is_open(&alone) && is_open(&both) && !is_open(&found(&[], None)));
    }

    #[test]
    fn a_choice_is_said_in_the_words_of_whoever_makes_it() {
        let choice = json!({"service_name": "web", "apps": [{"name": "web", "kind": "web", "root": "apps/web"}]});
        for nothing in [Value::Null, json!({"service_name": "web", "apps": []})] {
            assert_eq!(hint(&deployment("git", nothing), Reader::Person), None);
        }
        let said = |source: &str, reader: Reader| hint(&deployment(source, choice.clone()), reader).unwrap();
        assert!(said("git", Reader::Person).starts_with("`oxa deploy --from-git --app <name>` "));
        assert!(said("upload", Reader::Person).starts_with("`oxa deploy --app <name>` "));
        assert!(said("git", Reader::Agent).contains("deploy_create with from_git: true and `apps`"));
        assert!(said("upload", Reader::Agent).contains("deploy_create with `apps`"));

        let said = |names: &[&str], reader: Reader| hint(&found(names, Some("compose.yaml")), reader).unwrap();
        let person = said(&["web"], Reader::Person);
        assert!(person.starts_with("`oxa deploy --from-git --compose compose.yaml` runs everything"), "{person}");
        assert!(person.contains("`oxa deploy --from-git --app <name>`"), "{person}");
        assert!(!said(&[], Reader::Person).contains("--app"));
        let agent = said(&["web"], Reader::Agent);
        for part in
            ["with from_git: true and either `compose_file` \"compose.yaml\"", "Or with from_git: true and `apps`"]
        {
            assert!(agent.contains(part), "{agent}");
        }
        assert!(!said(&[], Reader::Agent).contains("`apps`"));
    }
}
