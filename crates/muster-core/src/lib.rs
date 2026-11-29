//! muster-core: the agent registry, manifests, denylist, labels, routes, doctor and probe.
//!
//! No daemon and no network listener. muster reads no credential; it passes its environment to
//! child processes unchanged.

pub mod accounts;
pub mod cache_analysis;
pub mod cache_prices;
pub mod catalogue;
pub mod clock;
pub mod compaction;
pub mod ctxderive;
pub mod ctxversion;
pub mod denylist;
pub mod doctor;
pub mod dshpin;
pub mod env;
pub mod event;
pub mod fsx;
pub mod invcache;
pub mod labels;
pub mod manifest;
pub mod mcpconfig;
pub mod overlay;
pub mod patcher;
pub mod patcher_bridge;
pub mod paths;
pub mod plan_windows;
pub mod probe;
pub mod proc;
pub mod projects;
pub mod providers;
pub mod prune;
pub mod record;
pub mod registry;
mod rollout_walk;
pub mod routes;
pub mod rpc;
pub mod sanitize;
pub mod snapshot;
pub mod tokest;
pub mod transcript;
pub mod turnlog;
