pub(super) mod jobs;
pub(super) mod ledger;
pub(super) mod library;
pub(super) mod notes;
pub(super) mod routes;
pub(super) mod settings;
pub(super) mod stats;
pub(super) mod swarm;
pub(super) mod sync;
pub(super) mod workbench;
pub(super) mod workbench_jobs;

use serde::Deserialize;

#[derive(Deserialize, Default)]
pub struct FlashQuery {
    pub msg: Option<String>,
    pub err: Option<String>,
    pub job: Option<String>,
    pub filter: Option<String>,
    pub inactive: Option<String>,
}
