//! The cases of `claims_oracle.jsonl` and `claims_oracle_posix.jsonl`
//! (`gen_claims_oracle`): their trees, roots and claims, and what
//! `check_claim` read of each file's `ast.parse`, replayed by the text's
//! digest.

use std::cell::RefCell;
use std::collections::BTreeMap;

use bettermemory_core::claims::oracle::{check_claim, Assign, Bindings, ModuleBindings};
use bettermemory_core::claims::parse_claim;
use bettermemory_core::fsdata::{Flavour, Fs};
use bettermemory_core::handler_claims::posix_path_text;
use bettermemory_core::symbols::{Declined, Machine};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::symbols::{root_of, spelled, text};

/// The module reads as the reference answered them, looked up by the
/// SHA-256 of the text in UTF-8. A text no file of the case decodes to
/// is a miss.
pub struct Replay {
    by_digest: BTreeMap<String, Option<Bindings>>,
    pub misses: RefCell<usize>,
}

fn bindings_of(value: &Value) -> Option<Bindings> {
    if value.is_null() {
        return None;
    }
    Some(Bindings {
        defs: value["defs"].as_array().unwrap().iter().map(text).collect(),
        assigns: value["assigns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| Assign {
                name: text(&one[0]),
                value: (!one[1].is_null()).then(|| text(&one[1])),
                annotated: one[2].as_bool().unwrap(),
            })
            .collect(),
    })
}

impl Replay {
    pub fn of(case: &Value) -> Replay {
        let mut by_digest = BTreeMap::new();
        for entry in case["n"].as_object().expect("the reads").values() {
            if !entry.is_null() {
                by_digest.insert(
                    entry["h"].as_str().unwrap().to_owned(),
                    bindings_of(&entry["v"]),
                );
            }
        }
        Replay {
            by_digest,
            misses: RefCell::new(0),
        }
    }
}

impl ModuleBindings for Replay {
    fn bindings(&self, source: &[u32]) -> Option<Bindings> {
        let utf8: String = source
            .iter()
            .map(|&c| char::from_u32(c).expect("decoded text holds no surrogate"))
            .collect();
        let digest = super::hex(&Sha256::digest(utf8.as_bytes()));
        match self.by_digest.get(&digest) {
            Some(bindings) => bindings.clone(),
            None => {
                *self.misses.borrow_mut() += 1;
                None
            }
        }
    }
}

/// The answers of a case: the key they stand under and `annotated`.
pub const READS: [(&str, bool); 2] = [("r", false), ("s", true)];

/// Each claim of the case checked over `fs`, with `here` the case's
/// directory and the working directory: the reason as the fixture
/// spells it (null where the claim holds), or the decline.
pub fn run<F: Fs + ?Sized>(
    case: &Value,
    fs: &F,
    flavour: Flavour,
    here: &str,
    modules: &Replay,
    annotated: bool,
) -> Vec<Result<Value, Declined>> {
    let root = posix_path_text(&root_of(&case["w"], here));
    let machine = Machine {
        fs,
        flavour,
        cwd: here.as_bytes(),
    };
    case["q"]
        .as_array()
        .expect("the claims")
        .iter()
        .map(|raw| {
            let claim = parse_claim(&text(raw)).expect("a claim that parses");
            check_claim(&claim, &root, &machine, modules, annotated)
                .map(|reason| reason.map_or(Value::Null, |r| spelled(&r)))
        })
        .collect()
}
