//! An app as somebody names it: a slug of the catalogue, or a compose file with the `oxarium.json` beside it, and the
//! answers to what it asks for.
//!
//! The server reads and judges a compose file. Here it is found, held against the contract's sizes and sent. People keep
//! passwords in these files and in `.env` files: no message repeats anything of them but the names of variables.

use std::collections::BTreeSet;
use std::fs::File;
use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::api::apps::AppSource;
use crate::api::url::{KEY_RULE, is_valid_key};
use crate::dotenv;
use crate::error::{Error, Result};
use crate::prompt::read_limited;

/// The contract's sizes.
const COMPOSE_MAX: usize = 256 * 1024;
const SETTINGS_MAX: usize = 64 * 1024;
const VALUE_MAX: usize = 32 * 1024;
const VALUES_MAX: usize = 200;
const PROJECT_NAME_MAX: usize = 60;
const ENV_FILE_MAX: usize = 1024 * 1024;

/// What Oxarium needs to know beyond the compose file.
const SETTINGS_FILE: &str = "oxarium.json";
/// What Docker Compose looks for in a directory, in its order.
const COMPOSE_FILES: [&str; 4] = ["compose.yaml", "compose.yml", "docker-compose.yml", "docker-compose.yaml"];

/// What is sent, and what messages say about it.
#[derive(Debug, Default)]
pub struct Asked {
    pub source: AppSource,
    /// How messages call the compose file.
    pub file: String,
    /// The settings that were found beside the compose file: nobody has named them.
    pub found: Option<PathBuf>,
    /// The directory of the compose file.
    pub dir: Option<PathBuf>,
    /// The settings that somebody gave one by one, above those of a file.
    by_hand: Map<String, Value>,
    /// The names that came from an `.env` file. The compose file need not use them.
    from_env_file: BTreeSet<String>,
    /// Those that it did not use.
    pub unused: Vec<String>,
}

impl Asked {
    /// The app as the server has it already, for an update.
    pub fn installed() -> Self {
        Self { file: "docker-compose.yml".to_owned(), ..Self::default() }
    }

    /// An app of the catalogue.
    pub fn app(slug: &str) -> Self {
        let source = AppSource { slug: Some(slug.trim().to_ascii_lowercase()), ..AppSource::default() };
        Self { source, ..Self::installed() }
    }

    /// The text of a compose file.
    pub fn text(text: String) -> Result<Self> {
        if text.len() > COMPOSE_MAX {
            return Err(Error::invalid(format!("the compose file is larger than {COMPOSE_MAX} bytes")));
        }
        let source = AppSource { compose: Some(text), ..AppSource::default() };
        Ok(Self { source, ..Self::installed() })
    }

    /// A compose file of the repository that is deployed, by its path there. The settings beside it come with the code:
    /// `settings` lie over them.
    pub fn repository(path: &str, settings: Option<&Path>) -> Result<Self> {
        let settings = settings.map(settings_of).transpose()?;
        let source = AppSource { compose_file: Some(path.to_owned()), settings, ..AppSource::default() };
        Ok(Self { source, file: path.to_owned(), ..Self::default() })
    }

    /// A compose file, a directory that has one, or stdin (`-`). Without `settings`, the `oxarium.json` beside it.
    pub fn file(path: &Path, settings: Option<&Path>) -> Result<Self> {
        if path == Path::new("-") {
            let text = read_limited(std::io::stdin().lock(), COMPOSE_MAX, "the compose file on stdin")?;
            let source = AppSource {
                compose: Some(text),
                settings: settings.map(settings_of).transpose()?,
                ..AppSource::default()
            };
            return Ok(Self { source, file: "stdin".to_owned(), ..Self::default() });
        }
        let path = if path.is_dir() { inside(path)? } else { path.to_owned() };
        let text = text_of(&path, COMPOSE_MAX)?;
        let dir = match path.parent() {
            Some(parent) if parent != Path::new("") => parent.to_owned(),
            _ => PathBuf::from("."),
        };
        let beside = Some(dir.join(SETTINGS_FILE)).filter(|beside| settings.is_none() && beside.is_file());
        let settings = settings.or(beside.as_deref()).map(settings_of).transpose()?;
        let source = AppSource { compose: Some(text), settings, ..AppSource::default() };
        let file = path.display().to_string();
        Ok(Self { source, file, found: beside, dir: Some(dir), ..Self::default() })
    }

    /// The answers of an `.env` file, and those that somebody gave by hand above them.
    pub fn answer(
        &mut self,
        env_file: Option<&Path>,
        by_hand: impl IntoIterator<Item = (String, String)>,
    ) -> Result<()> {
        if let Some(path) = env_file {
            let what = path.display().to_string();
            let text = if path == Path::new("-") {
                read_limited(std::io::stdin().lock(), ENV_FILE_MAX, "the .env file on stdin")?
            } else {
                text_of(path, ENV_FILE_MAX)?
            };
            for entry in dotenv::parse(&text)? {
                self.set(&entry.key, &entry.value)
                    .map_err(|e| Error::invalid(format!("{what}, line {}: {e}", entry.line)))?;
                self.from_env_file.insert(entry.key);
            }
        }
        for (name, value) in by_hand {
            self.set(&name, &value)?;
        }
        let count = self.source.values.len();
        if count > VALUES_MAX {
            return Err(Error::invalid(format!(
                "{count} answers are more than the {VALUES_MAX} that one app takes; leave out what the compose file does \
                 not use"
            )));
        }
        Ok(())
    }

    /// One answer. What somebody names by hand has to be used by the file.
    pub fn set(&mut self, name: &str, value: &str) -> Result<()> {
        if !is_valid_key(name) {
            return Err(Error::invalid(format!("{name:?} is not a variable's name: {KEY_RULE}")));
        }
        if value.len() > VALUE_MAX {
            return Err(Error::invalid(format!("the value of {name} is larger than {VALUE_MAX} bytes")));
        }
        self.from_env_file.remove(name);
        self.source.values.insert(name.to_owned(), value.to_owned());
        Ok(())
    }

    /// The service and port of the web page (`app:3000`), above what the settings say.
    pub fn web(&mut self, text: &str) -> Result<()> {
        let parts = text.rsplit_once(':').and_then(|(service, port)| Some((service.trim(), port.trim().parse().ok()?)));
        let Some((service, port)) = parts.filter(|(service, port): &(&str, u16)| !service.is_empty() && *port > 0)
        else {
            return Err(Error::usage(format!("{text:?} is not SERVICE:PORT, such as app:3000")));
        };
        self.put("web", json!([{ "service": service, "port": port }]));
        Ok(())
    }

    /// What runs once before a new version of a service starts, by the service's name: this and nothing else. Without a
    /// command nothing runs before that one.
    pub fn release(&mut self, commands: Vec<(String, String)>) {
        let commands = commands.into_iter().map(|(service, command)| (service, command.trim().to_owned()));
        let commands: Map<String, Value> = commands
            .filter(|(_, command)| !command.is_empty())
            .map(|(service, command)| (service, json!(command)))
            .collect();
        self.put("release", Value::Object(commands));
    }

    fn put(&mut self, setting: &str, value: Value) {
        self.source.settings.get_or_insert_with(Map::new).insert(setting.to_owned(), value.clone());
        self.by_hand.insert(setting.to_owned(), value);
    }

    /// Runs this Postgres of the file as its own container.
    pub fn own_database(&mut self, service: &str) {
        self.source.managed.insert(service.to_owned(), false);
    }

    /// The repository around the compose file, and the file's path in it: the whole one that Git knows, as what the file
    /// builds can be anywhere in it, else its directory. `None`: it came from stdin.
    pub fn in_repository(&self) -> Option<(PathBuf, String)> {
        let dir = self.dir.as_ref()?.canonicalize().ok()?;
        let name = Path::new(&self.file).file_name()?;
        // Somebody who keeps their settings in Git has everything of theirs in that repository.
        let home = std::env::home_dir().and_then(|home| home.canonicalize().ok());
        let is_top = |above: &&Path| above.join(".git").exists() && Some(*above) != home.as_deref();
        let top = dir.ancestors().find(is_top).unwrap_or(&dir).to_owned();
        let path = dir.strip_prefix(&top).ok()?.join(name);
        let parts: Option<Vec<&str>> = path.iter().map(|part| part.to_str()).collect();
        Some((top, parts?.join("/")))
    }

    /// The same as a file of the repository around it, for a server that builds what is in there, and the top of that.
    /// The settings beside the file come with the code, so only those are sent that somebody has named.
    pub fn with_its_code(&self, settings: Option<&Path>) -> Result<Option<(PathBuf, Self)>> {
        let Some((top, path)) = self.in_repository() else { return Ok(None) };
        let mut whole = Self::repository(&path, settings)?;
        for (setting, value) in &self.by_hand {
            whole.put(setting, value.clone());
        }
        whole.source.values = self.source.values.clone();
        whole.source.managed = self.source.managed.clone();
        Ok(Some((top, whole)))
    }

    /// The name of a project for it: that of the settings, else of its directory, as Docker Compose does it.
    pub fn project_name(&self) -> Option<String> {
        let settings = self.source.settings.as_ref();
        let named = settings.and_then(|s| s.get("name")).and_then(Value::as_str).map(str::to_owned);
        let name = named.or_else(|| {
            let dir = self.dir.as_ref()?.canonicalize().ok()?;
            Some(dir.file_name()?.to_str()?.to_owned())
        })?;
        Some(name.trim().chars().take(PROJECT_NAME_MAX).collect()).filter(|name: &String| !name.is_empty())
    }

    /// Sends it. Names of the `.env` file that the compose file does not use are left out, and it is sent once more:
    /// a server that refuses an answer has made nothing yet.
    pub fn send<T>(&mut self, mut send: impl FnMut(&AppSource) -> Result<T>) -> Result<T> {
        loop {
            match send(&self.source) {
                Err(refusal) if self.leave_out(&refusal) => {}
                answer => return answer,
            }
        }
    }

    fn leave_out(&mut self, refusal: &Error) -> bool {
        let Error::Api(api) = refusal else { return false };
        let unknown = api.problem.errors.iter().filter(|e| e.code == "unknown");
        let unused: Vec<String> = unknown
            .filter_map(|e| e.field.strip_prefix("values."))
            .filter(|name| self.from_env_file.contains(*name))
            .map(str::to_owned)
            .collect();
        for name in &unused {
            self.from_env_file.remove(name);
            self.source.values.remove(name);
        }
        let some = !unused.is_empty();
        self.unused.extend(unused);
        some
    }
}

/// A file as the repository around it calls it: `./deploy/compose.yaml` is `deploy/compose.yaml`. `None`: that is no path
/// from its top.
pub fn place_in_repository(path: &Path) -> Option<String> {
    let named = |part| match part {
        Component::Normal(name) => name.to_str(),
        _ => None,
    };
    let parts: Option<Vec<&str>> = path.components().filter(|part| *part != Component::CurDir).map(named).collect();
    parts.map(|parts| parts.join("/")).filter(|path| !(path.is_empty() || path == "-"))
}

/// `NAME=VALUE`, as `argument` takes them. `form`: how messages call it.
pub fn pairs(argument: &str, form: &str, arguments: &[String]) -> Result<Vec<(String, String)>> {
    let pair = |(n, text): (usize, &String)| match text.split_once('=') {
        Some((name, value)) => Ok((name.to_owned(), value.to_owned())),
        // Its text is not repeated: a password whose name was forgotten looks the same.
        None => Err(Error::usage(format!("{argument} takes {form}, and number {} has no `=`", n + 1))),
    };
    arguments.iter().enumerate().map(pair).collect()
}

/// The compose file of a directory.
fn inside(dir: &Path) -> Result<PathBuf> {
    COMPOSE_FILES
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
        .ok_or_else(|| Error::invalid(format!("{} has none of {}", dir.display(), COMPOSE_FILES.join(", "))))
}

fn text_of(path: &Path, max: usize) -> Result<String> {
    let what = path.display().to_string();
    let file = File::open(path).map_err(|e| Error::io(&format!("cannot open {what}"), &e))?;
    read_limited(file, max, &what)
}

/// The content of an `oxarium.json`.
fn settings_of(path: &Path) -> Result<Map<String, Value>> {
    let what = path.display();
    match serde_json::from_str(&text_of(path, SETTINGS_MAX)?) {
        Ok(Value::Object(settings)) => Ok(settings),
        Ok(_) => Err(Error::invalid(format!("{what} is not a JSON object"))),
        // Not in the parser's words, which can hold a piece of the file.
        Err(e) => Err(Error::invalid(format!("{what} is not JSON (line {}, column {})", e.line(), e.column()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(errors: Value) -> Error {
        let body = json!({"title": "x", "status": 422, "code": "validation_failed", "errors": errors});
        Error::from_response(422, Some(body), None)
    }

    #[test]
    fn a_file_a_directory_and_the_settings_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        assert!(Asked::file(dir.path(), None).unwrap_err().to_string().contains("docker-compose.yml"));
        std::fs::write(at("docker-compose.yml"), "services: {a: {image: b}}\n").unwrap();
        let asked = Asked::file(&at("docker-compose.yml"), None).unwrap();
        assert_eq!(asked.source.compose.as_deref(), Some("services: {a: {image: b}}\n"));
        assert!(asked.source.settings.is_none() && asked.found.is_none());
        assert_eq!(asked.project_name(), dir.path().file_name().and_then(|n| n.to_str()).map(str::to_owned));

        std::fs::write(at("oxarium.json"), r#"{"name": " Shop ", "web": [{"service": "a", "port": 80}]}"#).unwrap();
        // Docker Compose takes `compose.yaml` first.
        std::fs::write(at("compose.yaml"), "services: {b: {image: c}}\n").unwrap();
        let asked = Asked::file(dir.path(), None).unwrap();
        assert_eq!(asked.source.compose.as_deref(), Some("services: {b: {image: c}}\n"));
        assert_eq!(asked.found.as_deref(), Some(&*at("oxarium.json")));
        assert_eq!(asked.project_name().as_deref(), Some("Shop"));

        // Named settings win over those beside the file.
        std::fs::write(at("other.json"), r#"{"memory": 300}"#).unwrap();
        let asked = Asked::file(dir.path(), Some(&at("other.json"))).unwrap();
        assert_eq!((asked.source.settings, asked.found), (json!({"memory": 300}).as_object().cloned(), None));
    }

    #[test]
    fn the_repository_around_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(top.join("shop/deploy")).unwrap();
        std::fs::write(top.join("shop/deploy/compose.yaml"), "services: {a: {build: ..}}\n").unwrap();
        let of = |path: &str| Asked::file(&top.join(path), None).unwrap().in_repository().unwrap();
        assert_eq!(of("shop/deploy"), (top.join("shop/deploy"), "compose.yaml".to_owned()));
        // Git knows a larger one.
        std::fs::create_dir(top.join("shop/.git")).unwrap();
        assert_eq!(of("shop/deploy/compose.yaml"), (top.join("shop"), "deploy/compose.yaml".to_owned()));
        assert!(Asked::text("services: {}".into()).unwrap().in_repository().is_none());

        let asked = Asked::repository("deploy/compose.yaml", None).unwrap();
        assert_eq!(Value::Object(asked.source.body()), json!({"compose_file": "deploy/compose.yaml"}));
        assert_eq!(asked.file, "deploy/compose.yaml");

        // What lies beside it comes with the code.
        std::fs::write(top.join("shop/deploy/oxarium.json"), r#"{"name": "Shop"}"#).unwrap();
        let mut asked = Asked::file(&top.join("shop/deploy"), None).unwrap();
        asked.answer(None, [("TITLE".to_owned(), "Corner".to_owned())]).unwrap();
        asked.own_database("db");
        let (dir, whole) = asked.with_its_code(None).unwrap().unwrap();
        assert_eq!(dir, top.join("shop"));
        assert_eq!(
            Value::Object(whole.source.body()),
            json!({"compose_file": "deploy/compose.yaml", "values": {"TITLE": "Corner"}, "managed": {"db": false}})
        );
        // What somebody has said beside that is not in it.
        asked.web("a:80").unwrap();
        asked.release(vec![("a".to_owned(), " npm run migrate ".to_owned()), ("b".to_owned(), " ".to_owned())]);
        let by_hand = json!({"web": [{"service": "a", "port": 80}], "release": {"a": "npm run migrate"}});
        let (_, whole) = asked.with_its_code(None).unwrap().unwrap();
        assert_eq!(whole.source.settings, by_hand.as_object().cloned());
        std::fs::write(top.join("other.json"), r#"{"memory": 300, "release": {"c": "make tables"}}"#).unwrap();
        let (_, whole) = asked.with_its_code(Some(&top.join("other.json"))).unwrap().unwrap();
        let settings = whole.source.settings.unwrap();
        assert_eq!((&settings["memory"], &settings["release"]), (&json!(300), &by_hand["release"]));
        // Nothing runs, also not what was found.
        asked.release(vec![("a".to_owned(), String::new())]);
        let (_, whole) = asked.with_its_code(None).unwrap().unwrap();
        assert_eq!(whole.source.settings.unwrap()["release"], json!({}));
    }

    #[test]
    fn what_is_not_settings_is_told_without_its_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oxarium.json");
        for (text, want) in
            [("{\n \"values\": hunter2 }", "line 2, column 12"), ("[\"hunter2\"]", "is not a JSON object")]
        {
            std::fs::write(&path, text).unwrap();
            let error = settings_of(&path).unwrap_err().to_string();
            assert!(error.contains(want) && !error.contains("hunter2"), "{error}");
        }
        std::fs::write(&path, format!("{{\"a\": \"{}\"}}", "x".repeat(SETTINGS_MAX))).unwrap();
        assert!(settings_of(&path).unwrap_err().to_string().contains("larger than 65536 bytes"));
        assert!(Asked::text("x".repeat(COMPOSE_MAX + 1)).is_err());
    }

    #[test]
    fn answers_from_a_file_and_by_hand() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        std::fs::write(&path, "# mine\nDB_PASSWORD=hunter2\ntz=UTC\nURL='https://a?b=c'\n").unwrap();
        let mut asked = Asked::app(" Umami ");
        assert_eq!(asked.source.slug.as_deref(), Some("umami"));
        let by_hand = ["tz=Asia/Jakarta".into(), "KEY=a=b".into(), "EMPTY=".into()];
        let by_hand = pairs("--set", "NAME=VALUE", &by_hand).unwrap();
        asked.answer(Some(&path), by_hand).unwrap();
        let values: Vec<(&str, &str)> = asked.source.values.iter().map(|(k, v)| (&**k, &**v)).collect();
        assert_eq!(
            values,
            [
                ("DB_PASSWORD", "hunter2"),
                ("EMPTY", ""),
                ("KEY", "a=b"),
                ("URL", "https://a?b=c"),
                ("tz", "Asia/Jakarta")
            ]
        );
        assert!(!format!("{asked:?}").contains("hunter2"));

        // Whoever forgets the name before a password does not read it in a log afterwards.
        let error = pairs("--set", "NAME=VALUE", &["A=b".into(), "hunter3".into()]).unwrap_err().to_string();
        assert!(error.contains("number 2") && !error.contains("hunter3"), "{error}");
        assert!(asked.set("1A", "x").is_err() && asked.set("a-b", "x").is_err());
        assert!(asked.set("BIG", &"x".repeat(VALUE_MAX + 1)).is_err());
        std::fs::write(&path, "OK=1\nnot-a-name=hunter2\n").unwrap();
        let error = asked.answer(Some(&path), Vec::new()).unwrap_err().to_string();
        assert!(error.contains("line 2") && error.contains("not-a-name") && !error.contains("hunter2"), "{error}");
        let many = (0..=VALUES_MAX).map(|n| (format!("N{n}"), "x".to_owned()));
        assert!(Asked::app("umami").answer(None, many).is_err());
    }

    #[test]
    fn names_of_the_env_file_that_nothing_uses_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        std::fs::write(&path, "USED=1\nEDITOR=vi\nPAGER=less\nBOTH=x\n").unwrap();
        let mut asked = Asked::app("umami");
        asked.answer(Some(&path), [("BOTH".to_owned(), "y".to_owned())]).unwrap();
        let mut sent = Vec::new();
        let answer = asked.send(|source| {
            sent.push(source.values.keys().cloned().collect::<Vec<_>>());
            let unknown = |name: &str| json!({"field": format!("values.{name}"), "code": "unknown"});
            match sent.len() {
                1 => Err(refusal(json!([unknown("EDITOR"), unknown("PAGER")]))),
                _ => Ok(source.values.len()),
            }
        });
        assert_eq!(answer.unwrap(), 2);
        assert_eq!(sent, [vec!["BOTH", "EDITOR", "PAGER", "USED"], vec!["BOTH", "USED"]]);
        assert_eq!(asked.unused, ["EDITOR", "PAGER"]);

        // What was named by hand, and every other mistake, comes back.
        for errors in [
            json!([{"field": "values.BOTH", "code": "unknown"}]),
            json!([{"field": "values.USED", "code": "invalid_format"}]),
            json!([{"field": "name", "code": "unknown"}]),
        ] {
            let mut calls = 0;
            let refused = asked.send(|_| {
                calls += 1;
                Err::<(), Error>(refusal(errors.clone()))
            });
            assert!(refused.is_err() && calls == 1, "{errors}");
        }
    }

    #[test]
    fn the_web_page_of_an_own_file() {
        let mut asked = Asked::text("services: {}".into()).unwrap();
        asked.source.settings = json!({"memory": 300}).as_object().cloned();
        asked.web("app:3000").unwrap();
        asked.own_database("db");
        assert_eq!(
            Value::Object(asked.source.body()),
            json!({"compose": "services: {}", "settings": {"memory": 300, "web": [{"service": "app", "port": 3000}]},
                   "managed": {"db": false}})
        );
        for bad in ["app", ":3000", "app:", "app:0", "app:70000", "app:http"] {
            assert!(asked.web(bad).is_err(), "{bad}");
        }
    }
}
