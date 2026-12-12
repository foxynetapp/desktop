//! The fallbacks when core or the network lookup fails to open: an empty catalog and no lookups, so the window
//! still opens and shows the error.

use anyhow::{Result, bail};

use crate::application::{
    model::{GroupView, ImportPreview, Latency, NetInfo, ServerView},
    ports::{Catalog, LatEvent, NetLookup, Prober},
};

pub struct NoCore;

impl Catalog for NoCore {
    fn protocols(&self) -> Result<Vec<String>> {
        Ok(vec![])
    }
    fn text(&self, id: &str) -> String {
        id.to_string()
    }
    fn groups(&self) -> Result<Vec<GroupView>> {
        Ok(vec![])
    }
    fn servers(&self, _: &str) -> Result<Vec<ServerView>> {
        Ok(vec![])
    }
    fn preview(&self, _: &str) -> Result<ImportPreview> {
        Ok(ImportPreview::Failed("Importing needs foxy-core, which isn't wired in yet.".into()))
    }
    fn import(&self, _: &str, _: &crate::application::model::ImportOptions) -> Result<String> {
        bail!("foxy-core isn't wired in yet")
    }
    fn connect_plan(&self, _: &str) -> Result<foxy_ipc::ConnectPlan> {
        bail!("foxy-core isn't wired in yet")
    }
}

impl Prober for NoCore {
    fn run(&self, _: &[String], _: bool, _: &std::sync::atomic::AtomicBool, _: &(dyn Fn(LatEvent) + Sync)) -> Result<()> {
        Ok(())
    }
    fn run_draft(&self, _: &str, _: &serde_json::Value, _: &str, _: &std::sync::atomic::AtomicBool, _: &(dyn Fn(LatEvent) + Sync)) -> Result<()> {
        Ok(())
    }
    fn through_tunnel(&self, _: &str) -> Latency {
        Latency::Failed { engine: false }
    }
}

impl NetLookup for NoCore {
    fn current(&self, _: Option<&str>) -> Result<NetInfo> {
        Ok(NetInfo::default())
    }
}
