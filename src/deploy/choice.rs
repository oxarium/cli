//! Several apps in one repository (`compute.md`): a build that looked for one app and found these. Somebody says which
//! of them run, and each becomes a service of its own.

use super::needs::Reader;
use crate::api::models::{Deployment, FoundApp};
use crate::brand::BIN_NAME;
use crate::sanitize::display;

/// What there is to choose from.
pub fn apps(d: &Deployment) -> &[FoundApp] {
    d.choice.as_ref().map_or(&[], |choice| &choice.apps)
}

/// The one that most people mean: the site, and not what is written about it.
pub fn likely(apps: &[FoundApp]) -> Option<&FoundApp> {
    let called = |name: &str| apps.iter().find(|app| app.name == name);
    let site = called("web").or_else(|| called("app")).or_else(|| called("www"));
    site.or_else(|| apps.iter().find(|app| app.name != "docs")).or_else(|| apps.first())
}

/// The names in an answer to "Which of them should run?", or the word that is none of them. Enter alone means the
/// likely one.
pub fn picked(apps: &[FoundApp], answer: &str) -> Result<Vec<String>, String> {
    let words = answer.split([' ', ',', '\t']).filter(|word| !word.is_empty());
    let mut names: Vec<String> = Vec::new();
    for word in words {
        if !apps.iter().any(|app| app.name == word) {
            return Err(word.to_owned());
        }
        if !names.iter().any(|name| name == word) {
            names.push(word.to_owned());
        }
    }
    if names.is_empty() {
        names.extend(likely(apps).map(|app| app.name.clone()));
    }
    Ok(names)
}

/// `web (Next.js, apps/web)`
pub fn text(app: &FoundApp) -> String {
    let made_with = app.framework.as_deref().filter(|_| app.kind != "worker");
    format!("{} ({}, {})", display(&app.name), display(made_with.unwrap_or(&app.kind)), display(&app.root))
}

/// How to say which of them run.
pub fn hint(d: &Deployment, reader: Reader) -> Option<String> {
    if apps(d).is_empty() {
        return None;
    }
    let git = d.source.kind == "git";
    Some(match reader {
        Reader::Person => {
            let git = if git { " --from-git" } else { "" };
            format!("`{BIN_NAME} deploy{git} --app <name>` runs one of them, and one more with each other --app.")
        }
        Reader::Agent => {
            let git = if git { "from_git: true and " } else { "" };
            format!(
                "Several apps are in this repository: deployment.choice lists them. Call deploy_create with {git}`apps`, \
                 the names of those that should run; ask the user where that is not clear. Each becomes a service of \
                 its own, and nothing has to change in the repository."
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
        let apps = |names: &[&str]| -> Vec<FoundApp> {
            let app = |name: &&str| json!({"name": name, "kind": "web", "root": format!("apps/{name}")});
            serde_json::from_value(names.iter().map(app).collect()).unwrap()
        };
        let of = |names: &[&str], answer: &str| picked(&apps(names), answer);
        let names = |names: &[&str]| Ok(names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>());
        let all = ["admin", "docs", "web"];
        assert_eq!(of(&all, "docs web"), names(&["docs", "web"]));
        assert_eq!(of(&all, " web,docs,, web "), names(&["web", "docs"]));
        assert_eq!(of(&all, "web shop"), Err("shop".to_owned()));
        // Enter alone.
        assert_eq!(of(&all, ""), names(&["web"]));
        assert_eq!(of(&["docs", "admin"], ""), names(&["admin"]));
        assert_eq!(of(&["docs"], ""), names(&["docs"]));
        assert_eq!(of(&[], ""), names(&[]));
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
    }
}
