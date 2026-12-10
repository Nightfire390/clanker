//! The Lua-extensible harness core (spec v1.0): the agent is a Lua program
//! (T1), orchestration lives in the config (T2), the model's capability is a
//! subset of the config author's (T3), there is no execution primitive (T4),
//! everything is a file (T5), and capability is authored and inspectable (T6).

pub mod api;
pub mod apidoc;
pub mod apitypes;
pub mod convert;
#[cfg(test)]
mod doc_tests;
pub mod events;
pub mod front;
pub mod host;
pub mod mcp;
pub mod replay;
pub mod store;
#[cfg(test)]
pub mod testkit;
#[cfg(test)]
mod tests;
pub mod vm;
pub mod watch;
