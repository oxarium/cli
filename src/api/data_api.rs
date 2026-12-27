//! The project's Data API (`contract/data-api.md`): its setting, what visitors reach in an environment's database, what
//! the advisor finds there, and a change, which a token can only ask for.

use serde_json::Value;

use super::url::{id_segment, query_string};
use super::{Change, Client, Json, Method, RequestOptions};
use crate::error::Result;

fn path(project_id: &str, rest: &str, environment_id: Option<&str>) -> Result<String> {
    let query = query_string(&[("environment_id", environment_id)]);
    Ok(format!("/v1/projects/{}/data-api{rest}{query}", id_segment("project", project_id)?))
}

impl Client {
    pub fn data_api(&self, project_id: &str) -> Result<Json<Value>> {
        self.get(&path(project_id, "", None)?)
    }

    /// What `anon` and `authenticated` reach; while it is off, what switching it on opens.
    pub fn data_api_objects(&self, project_id: &str, environment_id: &str) -> Result<Json<Value>> {
        self.get(&path(project_id, "/objects", Some(environment_id))?)
    }

    pub fn data_api_advice(&self, project_id: &str, environment_id: &str) -> Result<Json<Value>> {
        self.get(&path(project_id, "/advice", Some(environment_id))?)
    }

    /// `202`: it waits for an admin. `200`: the setting was so already.
    pub fn update_data_api(
        &self,
        project_id: &str,
        change: &Value,
        reason: Option<&str>,
    ) -> Result<Change<Json<Value>>> {
        let options = RequestOptions { reason, ..RequestOptions::default() };
        self.change_json(Method::Patch, &path(project_id, "", None)?, Some(change), &options)
    }
}
