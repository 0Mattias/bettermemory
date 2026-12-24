//! The five tools over a new throwaway store, called as `tools/call` calls
//! them, and the bodies no client is served (`upkeep_call`). Named by `#[path]` in the tests that serve a store of their own.
#![allow(dead_code)]

use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use bettermemory_core::config::{config_from_data, Ctx, Guards, Source};
use bettermemory_core::daemon_hooks::Heard;
use bettermemory_core::json::{dumps, loads, DumpOptions};
use bettermemory_core::live::host::{Environment, Host};
use bettermemory_core::live::{LiveTools, LogLines, Setup};
use bettermemory_core::mcp_args::ToolArguments;
use bettermemory_core::mcp_call::{Connection, Kernel, NoMiddleware, Reply};
use bettermemory_core::mcp_params::SdkParams;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::session::SessionRegistry;
use bettermemory_core::store::create::{create, System};
use bettermemory_core::toml;
use bettermemory_core::unicode::{cps, to_string};
use serde_json::{json, Value};

#[path = "upkeep_call.rs"]
mod upkeep_call;

const VERSION: &str = "0.0.0+test";
pub fn py(value: &Value) -> PyValue {
    loads(&cps(&value.to_string())).unwrap()
}

fn ready<F: Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("the kernel awaited"),
    }
}

pub struct Served {
    root: PathBuf,
    tools: Option<LiveTools>,
}

impl Drop for Served {
    fn drop(&mut self) {
        self.tools = None;
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Served {
    pub fn new() -> Served {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("bm-settle-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for folder in ["mem", "keys", "state"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let (store_path, keys_dir) = (root.join("mem"), root.join("keys"));
        let mut provider = System {
            engine_version: VERSION.to_owned(),
        };
        drop(create(&store_path, &keys_dir, &mut provider).expect("a new store"));
        let mut guards = Guards::default();
        let mut data = toml::loads("").unwrap();
        let config =
            config_from_data(&mut data, &Source::registry(), &mut Ctx::new(&mut guards)).unwrap();
        let lines: LogLines = Arc::new(|_, _| {});
        let state = cps(root.join("state").to_str().unwrap());
        let tools = LiveTools::open(Setup {
            config,
            store_path,
            keys_dir,
            version: VERSION.to_owned(),
            sessions: Arc::new(SessionRegistry::default()),
            host: Host::new(Environment::of_process(), Some(state), Arc::clone(&lines)),
            lines,
        })
        .expect("the tools open");
        Served {
            root,
            tools: Some(tools),
        }
    }

    /// The tools read what these hooks noted.
    pub fn hear(&mut self, heard: Arc<Heard>) {
        self.tools.as_mut().unwrap().hear(heard);
    }

    pub fn tools(&self) -> &LiveTools {
        self.tools.as_ref().unwrap()
    }

    /// One `tools/call`: the text answered, and whether it is an error.
    pub fn text(&self, tool: &str, arguments: &Value) -> (String, bool) {
        let text = self.reply(tool, &arguments.to_string());
        let value: Value = serde_json::from_str(&text).unwrap();
        let answered = value["content"][0]["text"].as_str().unwrap().to_owned();
        (answered, value["isError"] == true)
    }

    /// One `tools/call` whose arguments are this JSON text, which may hold
    /// what `serde_json` does not (a lone surrogate, a huge number): the
    /// result as JSON text. A protocol error or a wait panics.
    pub fn reply(&self, tool: &str, arguments: &str) -> String {
        let given = loads(&cps(arguments)).unwrap();
        if let Some(value) = upkeep_call::upkeep(self.tools(), tool, &given) {
            return to_string(&dumps(&value, DumpOptions::DEFAULT).unwrap()).unwrap();
        }
        let kernel = Kernel {
            params: &SdkParams,
            arguments: &ToolArguments,
            tools: self.tools(),
            version: VERSION,
        };
        let mut connection = Connection {
            initialized: true,
            ..Connection::default()
        };
        let params = format!("{{\"name\": \"{tool}\", \"arguments\": {arguments}}}");
        let params = loads(&cps(&params)).unwrap();
        let reply = ready(kernel.request(
            &mut connection,
            &mut NoMiddleware,
            &cps("tools/call"),
            Some(&params),
        ));
        let Reply::Result(value) = reply else {
            panic!("{reply:?}");
        };
        to_string(&dumps(&value, DumpOptions::DEFAULT).unwrap()).unwrap()
    }

    pub fn call(&self, tool: &str, arguments: Value) -> Value {
        let (text, error) = self.text(tool, &arguments);
        assert!(!error, "{tool} {arguments}: {text}");
        serde_json::from_str(&text).unwrap()
    }

    pub fn write(&self, content: &str, scopes: &[&str], review: Value) -> Value {
        self.call(
            "memory_write",
            json!({"content": content, "scopes": scopes, "review": review}),
        )
    }

    /// The log's rows of `kind`, oldest first.
    pub fn rows(&self, kind: &str) -> Vec<Value> {
        self.tools()
            .with_deps(|deps, _| {
                Ok(deps.store.binding.with_connection(|c| {
                    c.prepare("SELECT payload FROM log WHERE kind = ? ORDER BY seq")
                        .unwrap()
                        .query_map([kind], |r| r.get::<_, String>(0))
                        .unwrap()
                        .map(|p| serde_json::from_str(&p.unwrap()).unwrap())
                        .collect()
                }))
            })
            .unwrap()
    }
}

pub fn plain() -> Value {
    json!({"unsafe": 0, "secret": 0, "standing": 0})
}

pub fn standing() -> Value {
    json!({"unsafe": 0, "secret": 0, "standing": 1})
}

pub fn said(mut review: Value, words: &str) -> Value {
    review["said"] = json!(words);
    review
}

pub fn id(reply: &Value) -> String {
    assert_eq!(reply["status"], "committed", "{reply}");
    reply["id"].as_str().unwrap().to_owned()
}
