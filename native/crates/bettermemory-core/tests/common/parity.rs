//! Where the golden files are read from, what made them, and which of
//! their values this machine can be held to (unit PAR).
//!
//! `BM_GOLDEN_DIR` names a directory to read the golden files from in
//! place of the committed `tests/contract/golden`. Such a directory is
//! written by `python -m tests.contract.generate --out DIR --as-found`, and
//! holds a `platform.json` manifest saying what made it: the platform, the
//! Python, its SQLite and its Unicode data. The committed files were made
//! as the `COMMITTED_*` constants say (pinned against `tests/contract/generate.py` by
//! `the_committed_provenance_is_generate_py_s`).
//!
//! The tests sort into four classes (native/README.md, "Parity"):
//!
//! - (i) platform- and version-independent: always compared strictly.
//! - (ii) tied by design to the Python or Unicode version the port
//!   reproduces ([`PORT_PYTHON`], [`PORT_UNICODE`]): strict where the files
//!   were made under those versions; under others a case that differs is
//!   set aside and named, never failed and never hidden.
//! - (iii) floating-point score bits, a property of one platform: strict
//!   where the files were made on this platform; elsewhere a case that
//!   differs is set aside and named.
//! - (os) an expectation the operating system cannot meet, whatever made
//!   the files (Windows cannot remove an open file and has no mode bits):
//!   the test checks what holds there instead and records the case as set
//!   aside. No gate gives this class; a test passes it to [`record`] itself.
//!
//! A gate opens only on the files' recorded provenance, file by file, as
//! `tests/contract/generate.py`'s `*_GATED` sets gate the Python side. With
//! every gate shut a difference fails the test as it always did. With one
//! open, each case is still compared: an equal case counts as compared, a
//! differing one is printed with its difference and the reason and counted
//! as set aside. Every gated test prints one `PARITY` line (and appends it
//! to `BM_PARITY_LOG` when set) with both counts, so nothing set aside is
//! silent; `tools/native_parity.py` reads them.

use std::fmt::Display;
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::OnceLock;

use serde_json::{json, Value};

/// The Python and Unicode versions the port reproduces: its Unicode tables,
/// CPython 3.13.13's datetime parser (but for stated difference D1, whose
/// rows are the ungated `datetime_offsets.jsonl`'s) and `list.sort`, its
/// nesting budget.
pub const PORT_PYTHON: &str = "3.13.13";
pub const PORT_UNICODE: &str = "15.1.0";
/// The zlib whose `inflate` `gitobjects::stream` reproduces through
/// `zlib-rs`: where it stops and what input it has consumed there.
pub const PORT_ZLIB: &str = "1.2.12";
/// The pydantic-core whose coercions and errors the record models reproduce.
pub const PORT_PYDANTIC_CORE: &str = "2.50.1";
/// The SQLite the record store fixtures were written with: a store another
/// SQLite writes (its text affinity, its file layout) is a different input.
pub const PORT_SQLITE: &str = "3.50.4";

/// What made the committed files (`generate.py`'s pins).
pub const COMMITTED_PLATFORM: &str = "darwin-arm64";
pub const COMMITTED_PYTHON: &str = "3.13.13";
pub const COMMITTED_SQLITE: &str = "3.50.4";
pub const COMMITTED_UNICODE: &str = "15.1.0";
pub const COMMITTED_ZLIB: &str = "1.2.12";
pub const COMMITTED_PYDANTIC_CORE: &str = "2.50.1";

#[derive(Clone, Debug)]
pub struct Provenance {
    pub platform: String,
    pub python: String,
    pub sqlite: String,
    pub unicode: String,
    pub zlib: String,
    pub pydantic_core: String,
    /// "committed" or the manifest's path.
    pub source: String,
}

pub fn committed_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/contract/golden")
}

/// `BM_GOLDEN_DIR`, else the committed directory.
pub fn golden_dir() -> PathBuf {
    match std::env::var_os("BM_GOLDEN_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => committed_dir(),
    }
}

pub fn under_test_is_committed() -> bool {
    std::env::var_os("BM_GOLDEN_DIR").is_none_or(|d| d.is_empty())
}

/// What made the files under test.
pub fn provenance() -> &'static Provenance {
    static P: OnceLock<Provenance> = OnceLock::new();
    P.get_or_init(|| {
        if under_test_is_committed() {
            return Provenance {
                platform: COMMITTED_PLATFORM.into(),
                python: COMMITTED_PYTHON.into(),
                sqlite: COMMITTED_SQLITE.into(),
                unicode: COMMITTED_UNICODE.into(),
                zlib: COMMITTED_ZLIB.into(),
                pydantic_core: COMMITTED_PYDANTIC_CORE.into(),
                source: "committed".into(),
            };
        }
        let path = golden_dir().join("platform.json");
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            panic!(
                "BM_GOLDEN_DIR has no manifest at {}: {e}; write the directory with \
                 `python -m tests.contract.generate --out DIR --as-found`",
                path.display()
            )
        });
        let doc: Value = serde_json::from_str(&text).expect("platform.json is JSON");
        let field = |k: &str| {
            doc[k]
                .as_str()
                .unwrap_or_else(|| panic!("platform.json has no {k}"))
                .to_owned()
        };
        Provenance {
            platform: field("platform"),
            python: field("python"),
            sqlite: field("sqlite"),
            unicode: field("unicode"),
            // A manifest from before the zlib gate has no entry.
            zlib: doc["zlib"].as_str().unwrap_or("unknown").to_owned(),
            // A manifest from before the record models has no entry.
            pydantic_core: doc["pydantic_core"]
                .as_str()
                .unwrap_or("unknown")
                .to_owned(),
            source: path.display().to_string(),
        }
    })
}

/// This machine as `generate.platform_key()` names it
/// (`sys.platform`-`platform.machine().lower()`); `BM_PLATFORM_KEY`
/// overrides it on both sides, to simulate another platform.
pub fn runner_platform() -> String {
    if let Ok(key) = std::env::var("BM_PLATFORM_KEY") {
        if !key.is_empty() {
            return key;
        }
    }
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let machine = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "amd64",
        ("macos", "aarch64") | ("windows", "aarch64") => "arm64",
        (_, arch) => arch,
    };
    format!("{os}-{machine}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// Class (ii): the Python patch release the port reproduces.
    Python,
    /// Class (ii): the Unicode data the port carries.
    Unicode,
    /// Class (ii): the zlib whose `inflate` the stream port reproduces.
    Zlib,
    /// Class (iii): floating-point bits of one platform.
    Platform,
    /// Class (ii): the pydantic-core the record models reproduce.
    Pydantic,
    /// Class (ii): the SQLite that wrote the record store fixtures.
    Sqlite,
}

/// The gates of each golden file: the Python side's `*_GATED` sets, by
/// the generator that writes the file. SQLite is not a gate here: the
/// native build links its own SQLite, so a reference SQLite of another
/// version is recorded in the manifest and compared strictly. The one
/// exception is `models_stores.jsonl`, whose stores the reference SQLite
/// writes: their bytes are the input under test.
pub fn gates_of(file: &str) -> &'static [Gate] {
    use Gate::*;
    match file {
        // NFC, `str.lower`, `str.isspace` and `re`'s `\w` past ASCII.
        "attribution_unicode.jsonl" => &[Unicode],
        // Python 3.13 changed sort-run detection for partially ordered keys.
        "signed_key_sort_posix_python.jsonl" => &[Python],
        "origin_git_python.jsonl" => &[Python],
        // `os.lstat`'s ValueError for a NUL, worded by the release
        // (`gen_handler_host`).
        "handler_host_python.jsonl" => &[Python],
        "origin_git_posix.jsonl" | "origin_match_posix.jsonl" | "origin_pathspecs_posix.jsonl" => {
            &[Platform]
        }
        // The host's git writes the path logs (`gen_origin_dates_paths`).
        "origin_dates_paths_posix.jsonl" => &[Platform],
        // 3.13's `realpath` refuses a file with parts after it and leaves a
        // loop met past a missing part unresolved (`gen_origin_pathspecs`).
        "origin_pathspecs_posix_python.jsonl" => &[Python, Platform],
        // The host's git lists and checks a full clone's blobs
        // (`gen_origin_patch`).
        "origin_patch_posix.jsonl" => &[Platform],
        // The host's git answers the count leg's reads (`gen_drift_git_posix`).
        "drift_git_posix.jsonl" => &[Platform],
        // The host's git reads a tree holding both forms of a name and the
        // literal claim files' blobs (`gen_verify_spelling_layout`).
        "verify_spelling_layout_posix.jsonl" => &[Platform],
        // `git_bool` over every code point and the sources whose parse the
        // release decides (`gen_verify_spelling_layout`).
        "verify_spelling_layout_python.jsonl" => &[Python],
        // The body gates of memory_update past ASCII (`gen_handler_update_edit`).
        "handler_update_edit_unicode.jsonl" => &[Unicode],
        // The TypeError's text of an unhashable link type, which 3.14
        // words otherwise (`gen_handler_update_edit`).
        "handler_update_edit_python.jsonl" => &[Python],
        // `find_control_tokens` past ASCII (`gen_handlers_verify`).
        "handlers_verify_args_unicode.jsonl" => &[Unicode],
        // `Path.resolve` meets a link loop: 3.11 and 3.12 raise RuntimeError.
        "handlers_verify_gates_python.jsonl" => &[Python],
        "datetime_edges.jsonl"
        // `argparse` of 3.13.13: its texts and readings (`gen_argparse`).
        | "argparse_python.jsonl"
        | "argparse_subparsers_python.jsonl"
        | "argparse_help_python.jsonl"
        // The CLI's help pages and parser errors, as a process (`gen_native_process_menu`).
        | "native_process_menu_python.jsonl"
        // `log verify` as a process: its usage errors are `argparse`'s
        // texts, which 3.11 and 3.12 word otherwise
        // (`gen_cli_log_verify_process`).
        | "cli_log_verify_process_posix.jsonl"
        | "json_edges.jsonl"
        | "toml.jsonl"
        // The TypeError's text of an unhashable set element (`gen_use_tokens`).
        | "use_tokens_python.jsonl"
        // `fromisoformat` at its edges: 3.14 and later 3.13 releases read
        // an hour of 24, which 3.13.13 refuses; and `int()`'s digit-limit
        // text (`gen_eval_model`).
        | "eval_model_python.jsonl"
        // Stamps whose offset is zero hours, minutes and seconds with a
        // fraction: 3.13.13 reads UTC, 3.14 keeps the offset
        // (`gen_health_stats_acc`).
        | "health_stats_acc_python.jsonl"
        // Where the JSON decoder stops recursing (`gen_transcript`).
        | "transcript_python.jsonl"
        | "settings_python.json"
        | "settings_paths_python.json"
        | "membership_lines_python.jsonl"
        // Where the JSON decoder stops recursing (`gen_membership_migrate_report`).
        | "membership_migrate_report_python.jsonl"
        // CPython's text for a keyword passed twice (`gen_event_recorder`).
        | "event_recorder_python.jsonl"
        | "recorder_store_python_posix.jsonl"
        | "claims_python.jsonl"
        // `datetime.fromisoformat` at its edges (`gen_cli_common`).
        | "cli_common_python.jsonl"
        // `cli_context_posix.jsonl` has no gate: it is POSIX only
        // (`generate.POSIX_ONLY`: host `Path` spellings and hard links),
        // which its test's `#![cfg(unix)]` keeps (`gen_cli_context`).
        // `argparse`'s exits under the CLI root parser (`gen_cli_root`).
        | "cli_root_python.jsonl"
        // The `index` parser's exits and bare help (`gen_cli_index_cmd`).
        | "cli_index_cmd_python.jsonl"
        // `eval`'s help, refusals and `type=int` texts, `int()`'s digit
        // limit and `fromisoformat` at its edges (`gen_cli_eval`).
        | "cli_eval_python.jsonl"
        // The tokenizer and `literal_eval` of 3.13.13 (`gen_pysyntax`);
        // `pysyntax.jsonl`, the values alone, is not gated.
        | "pysyntax_python.jsonl"
        // `literal_eval` and `_canonical_repr` of 3.13.13 over mixed real
        // and complex arithmetic (`gen_pysyntax_literal`);
        // `pysyntax_literal.jsonl`, every other text, is not gated.
        | "pysyntax_literal_python.jsonl"
        // The module-mode tokenizer of 3.13.13 (`gen_pysyntax_module`).
        | "pysyntax_module.jsonl"
        // Its f-string tokens in the parser's mode (`gen_pysyntax_fstring`).
        | "pysyntax_fstring.jsonl"
        // What `ast.parse` of 3.13.13 accepts and builds (`gen_pysyntax_expr`);
        // its rows past Windows' C recursion limit are POSIX only.
        | "pysyntax_expr.jsonl"
        | "pysyntax_expr_posix.jsonl"
        // Its simple statements (`gen_pysyntax_stmt`), likewise split.
        | "pysyntax_stmt.jsonl"
        | "pysyntax_stmt_posix.jsonl"
        // Its statements in blocks (`gen_pysyntax_compound`), likewise split.
        | "pysyntax_compound.jsonl"
        | "pysyntax_compound_posix.jsonl"
        // Its definitions, decorators and `try` (`gen_pysyntax_definition`).
        | "pysyntax_definition.jsonl"
        // Its `match` statement and patterns (`gen_pysyntax_match`).
        | "pysyntax_match.jsonl"
        // Its type parameters and `type` statement (`gen_pysyntax_typeparams`).
        | "pysyntax_typeparams.jsonl"
        | "store_rotation_python.jsonl"
        // A reader's origin anchor or rekey payload nested past where
        // `json.loads` recurses (`gen_store_open_reader`).
        | "store_open_reader_python.jsonl"
        | "membership_shared_python.jsonl"
        // Pathlib changed absolute Windows path classification in Python 3.13.
        | "ring_binding_paths.jsonl"
        // Rows whose input is nested past where `json.loads` stops
        // recursing, which is the interpreter's and the system's
        // (`gen_log_keyfiles`, `gen_machine`).
        | "log_keyfiles_posix_python.jsonl"
        | "machine_facts_python.jsonl"
        | "capture_vocabulary_python.jsonl" => &[Python],
        // `history.printable` and code-point padding past ASCII
        // (`gen_eval_render`).
        "eval_render_unicode.jsonl" => &[Unicode],
        // `str.strip` of excerpts and the summary line of bodies past ASCII
        // (`gen_eval_rates`).
        "eval_rates_unicode.jsonl" => &[Unicode],
        // The same through `compute_eval`, and a scope past ASCII
        // (`gen_eval`).
        "eval_unicode.jsonl" => &[Unicode],
        // `str.isspace` and `str.isalnum` past ASCII (`gen_control_tokens`).
        "control_tokens_unicode.jsonl" => &[Unicode],
        // `str.isalnum`, `str.isspace` and `str.casefold` past the stable
        // code points (`gen_recall_render`).
        "recall_render_unicode.jsonl" => &[Unicode],
        // `str.isspace` and `str.casefold` past the stable code points in
        // `body_hash` and `token_of` (`gen_capture_batch`).
        "capture_batch_unicode.jsonl" => &[Unicode],
        // `capture_batch_store_posix.jsonl` has no gate: it is POSIX only
        // (`generate.POSIX_ONLY`: `time.tzset`), which its test's
        // `#![cfg(unix)]` keeps (`gen_capture_batch_store`).
        // `daily_count` of a naive `now` on 9999-12-31: 3.12 and later probe
        // the local time a day after it, past the calendar, where 3.11
        // answers (`gen_capture_batch_store`).
        "capture_batch_store_posix_python.jsonl" => &[Python],
        // `str.isspace` and `str.splitlines` past ASCII (`gen_machine`).
        "machine_facts_unicode.jsonl" => &[Unicode],
        // Which birth time `os.stat_result` carries is the release's and
        // the platform's (`gen_machine`).
        "machine_facts_platform.jsonl" => &[Python, Platform],
        // `str()` of facts nested 9,997 to 10,000 deep: CPython 3.13's C
        // recursion limit is 10,000 on macOS and Linux and 3,000 on
        // Windows (`gen_machine`).
        "machine_identity_python.jsonl" => &[Python, Platform],
        // Where pydantic-core's serializer stops: 255 deep for CPython, 99
        // on Windows (`gen_mcp_call`).
        "mcp_call_platform.jsonl" => &[Platform],
        // Lax validation of the MCP params models (`gen_mcp_params`).
        "mcp_args.jsonl" => &[Pydantic],
        "mcp_params.jsonl" => &[Pydantic],
        // A real id file's birth time through `open_machine` (`gen_machine`).
        "machine_open_platform.jsonl" => &[Python, Platform],
        // `str.isspace`, `str.istitle`, the general category and `\w`, `\d`
        // past ASCII (`gen_durability`).
        "durability_unicode.jsonl" => &[Unicode],
        // IGNORECASE folding, `\b`, `\w`, `\s` and `\d` past ASCII in the
        // transient-marker patterns, title case and the anchored `the new`
        // (`gen_durability`).
        "durability_markers_unicode.jsonl" => &[Unicode],
        // IGNORECASE folding, `\b`, `\w`, `\s` and `\d` past ASCII in the
        // capture rules (`gen_durability`).
        "durability_capture_unicode.jsonl" => &[Unicode],
        // IGNORECASE folding, `\b`, `\w`, `\s`, `\d` and `str.strip` past
        // ASCII in the user-claim patterns (`gen_user_claims`).
        "user_claims_unicode.jsonl" => &[Unicode],
        "lexicon.jsonl"
        | "verify_candidates_unicode.jsonl"
        // `str.isalpha` of the drive test over every code point.
        | "verify_anchoring_attest_unicode.jsonl"
        // `str.lower` of the extension over every code point.
        | "verify_anchoring_passes_unicode.jsonl"
        // `anchor_host_posix.jsonl` has no gate: it is POSIX only
        // (`generate.POSIX_ONLY`: links, `posixpath`), which its test's
        // `#![cfg(unix)]` keeps (`gen_anchor_host`).
        | "lexicon_spelling_tables.json"
        | "unicode.jsonl"
        | "unicode_sequences.jsonl"
        | "identity_caller_unicode.jsonl"
        | "membership_lines_unicode.jsonl"
        | "claims_unicode.jsonl"
        | "claim_drift_unicode.jsonl" => &[Unicode],
        // `str.isidentifier` over every code point and the `_` rule, which
        // is the same in every CPython 3 (`gen_unicode_xid`).
        "unicode_xid.jsonl" => &[Unicode],
        // The names `\N{...}` reads and their aliases, over Unicode
        // 15.1.0's name database (`gen_unicode_names`).
        "unicode_names.jsonl" => &[Unicode],
        // `re`'s `finditer` of three patterns past Latin-1, where `\w` and
        // `\s` follow the Unicode data (`gen_verify_candidates`).
        "verify_candidates_patterns_unicode.jsonl" => &[Unicode],
        // `str.islower` and `re`'s `\w` and `\s` past ASCII, through the
        // candidate scan (`gen_verify_candidates`).
        "verify_candidates_scan_unicode.jsonl" => &[Unicode],
        // `str.swapcase` and `str.lower` past ASCII, through the home probe
        // (`gen_verify_candidates`).
        "verify_candidates_keys_unicode.jsonl" => &[Unicode],
        // Link loops, which 3.11 and 3.12's `realpath` resolve otherwise,
        // and `_ClaimKeys` at the recursion limit (`gen_verify_candidates`).
        "verify_candidates_keys_python.jsonl" => &[Python],
        // `str.strip` and the sentence pattern of `first_summary_line` past
        // ASCII (`gen_response_objections`).
        "response_objections_unicode.jsonl" => &[Unicode],
        // Records read through pydantic models (`gen_store_bind_reads`).
        "store_bind_reads.jsonl" => &[Pydantic],
        "store_bind_standing.jsonl" => &[Pydantic],
        // pydantic-core's `from_json`, its values and messages (`gen_jiter`).
        "jiter.jsonl" => &[Pydantic],
        // `str.isalnum`, `str.isspace`, `str.lower` and `re`'s IGNORECASE
        // past ASCII, through the scope mismatch leaves (`gen_scope_match`).
        "scope_match_unicode.jsonl" => &[Unicode],
        // `re`'s IGNORECASE, `\s`, `str.isalnum` and `str.lower` past ASCII,
        // through the scope mismatch detectors (`gen_scope_match_detect`).
        "scope_match_detect_unicode.jsonl" => &[Unicode],
        // The body detectors past ASCII, through the write gates
        // (`gen_write_gates`).
        "write_gates_unicode.jsonl" => &[Unicode],
        // `Path.home()` of a home starting with `~`, which 3.14 reads as a
        // relative home (`gen_scope_match`).
        "scope_match_posix_python.jsonl" => &[Python],
        // Whether the scratch volume folds case (`gen_scope_match`).
        "scope_match_volume.jsonl" => &[Platform],
        // Store paths spelled as a volume that folds case and normalization
        // lists them (`gen_daemon_state`).
        "daemon_state_darwin.jsonl" => &[Platform],
        // `_sre`'s lower case, upper case and cased test, `re`'s categories
        // and the extra cases of `re._casefix` over every code point
        // (`gen_pyre`).
        "pyre_unicode.jsonl" => &[Unicode],
        // The interpreter's version, `_sre.MAGIC` and the digests of the
        // `re` sources the engine was read from (`gen_pyre`); an empty
        // negative lookaround, which `re._parser` parses to FAILURE from
        // 3.13 (`gen_pyre_tree`).
        // `tomllib`'s refusals (`gen_project_file`).
        "project_file_parse_python.jsonl" => &[Python],
        "pyre_python.jsonl" => &[Python],
        // 100 or more interim replies, more than 100 trailer lines, a
        // continuation after an empty first value, and the bytes past a
        // reply the reader's buffer holds (`gen_pyhttp`).
        "pyhttp_python.jsonl" => &[Python],
        // `http.HTTPStatus`'s phrases as uvicorn's `STATUS_PHRASES` sends
        // them: 3.11 and 3.12 name 413, 414, 416 and 422
        // otherwise
        // (`gen_h11_write`; read by the serve crate's
        // `serve_h11_write_golden`).
        "h11_write_python.jsonl" => &[Python],
        // The ports outside 0-65535, `getaddrinfo`'s answers (`gen_pyhttp`).
        "pyhttp_platform.jsonl" => &[Python, Platform],
        // `str.strip`, `str.lower`, `str.isalnum` and `re`'s `\s` and `\d`
        // past ASCII (`gen_models_text`).
        "models_text_unicode.jsonl" => &[Unicode],
        // `strftime`'s `%Y` of a year before 1000 is the C library's.
        "models_text_platform.jsonl" => &[Python, Platform],
        "search.jsonl"
        | "search_outer.jsonl"
        | "search_ranker.jsonl"
        | "search_store.jsonl"
        | "store_files.jsonl"
        | "store_bases.json"
        | "store_admission.json"
        | "store_real.json"
        | "store_real.sqlite" => &[Unicode, Platform],
        // memory_search's front over search_store's stores: score bits and
        // the tokenizer past ASCII (`gen_handler_search_front`).
        "handler_search_front_platform.jsonl" => &[Unicode, Platform],
        // The session brief's order by the hybrid scores and its whitespace
        // past ASCII (`gen_recall_brief_select`).
        "recall_brief_select_ranked.jsonl" => &[Unicode, Platform],
        // Where the JSON decoder stops recursing on a transcript's line
        // nested 20,000 deep, the stem of a name ending in a dot (3.14
        // drops the dot), the glob's raise for a path it cannot encode,
        // and `is_file` and `is_dir` on EACCES and ENAMETOOLONG, which 3.14
        // answers False (`gen_recall_brief_reads`).
        "recall_brief_reads_posix_python.jsonl" => &[Python],
        // memory_search whole over the same store and queries: each leg's
        // order follows FTS5's `bm25()` and the tokenizer past ASCII
        // (`gen_handler_search`).
        "handler_search.jsonl" => &[Unicode, Platform],
        // `ntpath` before 3.13 reads a path one separator begins, or a
        // separator then a colon, otherwise, and 3.11's `ntpath.join`
        // writes a separator after two that name no server and share
        // (`gen_membership_records`).
        "membership_records_paths_python.jsonl" => &[Python],
        // `str.strip`, `str.lower` and `repr` of names and witnesses past
        // ASCII (`gen_membership_records`).
        "membership_records_identity_python.jsonl" => &[Python],
        // `int()` of non-ASCII digits and lines past ASCII (`gen_membership_rows`).
        "membership_rows_python.jsonl" => &[Python],
        // `str.casefold` of project names past ASCII (`gen_membership_core`).
        "membership_core_unicode.jsonl" => &[Unicode],
        // `ntpath.normcase` and `abspath` ask the OS on a Windows host, so
        // `_dir_key` of a name past ASCII, `_rebase` from a Windows root and
        // the `ntpath` sweeps follow the host; the file holds rows of the
        // Python-gated file too (`gen_membership_records`).
        "membership_records_paths_platform.jsonl" => &[Python, Platform],
        // The tokenizer and `str.strip` past ASCII (`gen_search_dedup`).
        "search_dedup_unicode.jsonl" => &[Unicode],
        // `str.lower`, `str.split`, `str.isdigit`, `\b`, `\d` and the
        // tokenizer past ASCII (`gen_supersession_features`).
        "supersession_features_unicode.jsonl" => &[Unicode],
        // The tokenizer, `str.lower` and the features' patterns past ASCII
        // (`gen_supersession_detect`).
        "supersession_detect_unicode.jsonl" => &[Unicode],
        // `str.lower`, the tokenizer, `str.strip`, `float`'s digits and spaces
        // and `repr` past ASCII (`gen_conflicts`).
        "conflicts_unicode.jsonl" => &[Unicode],
        // The queue over stores opened as `store_rows_written.jsonl`'s are:
        // the index text is the tokenizer's, the records pydantic's
        // (`gen_conflicts.generate_queue_store`).
        "conflicts_queue_store.jsonl" => &[Unicode, Pydantic],
        // The tokenizer, `str.strip` and `\w` past ASCII (`gen_search_snippet`).
        "search_snippet_unicode.jsonl" => &[Unicode],
        // `\s` and the tokenizer past ASCII (`gen_review_tables`).
        "review_tables_unicode.jsonl" => &[Unicode],
        "models.jsonl" => &[Pydantic],
        // The SDK's JSON-RPC envelope union and pydantic-core's error text
        // (`gen_mcp_message`).
        "mcp_message.jsonl" => &[Pydantic],
        // The stdio transport's verdicts are `validate_json`'s
        // (`gen_mcp_stdio`).
        "mcp_stdio.jsonl" => &[Pydantic],
        // Episodes read through the model (`gen_store_journal`).
        "store_journal.jsonl" => &[Pydantic],
        // `str.strip`, `str.lower` and NFKC past ASCII (`gen_origin_remote`).
        "origin_remote_unicode.jsonl" => &[Unicode],
        // A bracketed host: `urlsplit`'s and `ipaddress`'s checks are the
        // release's; some of these URLs also hold text past ASCII.
        "origin_remote_python.jsonl" => &[Python, Unicode],
        // The tokenizer's and the digest's fingerprints read `unicodedata`.
        "store_create.json" => &[Unicode],
        // The order of rows a query without ORDER BY returns (`gen_store_digest_query`).
        "store_digest_query_sqlite.jsonl" => &[Sqlite],
        // The tokenizer's fingerprint decides a re-spelling; the digest's
        // rows are its tokens.
        "store_open.jsonl" | "store_open_upkeep.jsonl" | "store_open_rekey.jsonl" => &[Unicode],
        // The re-spelled index text and the tokenizer's fingerprint
        // (`gen_store_respell`).
        "store_respell.jsonl" => &[Unicode],
        // The created store's open and a second connection to it: the
        // tokenizer's fingerprint in a drift's warning, the digest's rows
        // (`gen_store_open_restore`, `gen_store_reopen`).
        "store_open_restore.jsonl" | "store_reopen.jsonl" => &[Unicode],
        // A `schema_steps` or a key ring binding nested past where
        // `json.loads` stops (`gen_store_open.python_cases`); a rekey
        // payload or an anchor nested so, and `sqlite3`'s OverflowError
        // text (`gen_store_open_upkeep.python_cases`).
        "store_open_python.jsonl" | "store_open_upkeep_python.jsonl" => &[Python, Unicode],
        // `sqlite3`'s OverflowError text, and a payload nested past where
        // `json.loads` stops, read by the owner's open and by a reopen
        // (`gen_store_open_restore.python_cases`,
        // `gen_store_reopen.python_cases`).
        "store_open_restore_python.jsonl" | "store_reopen_python.jsonl" => &[Python, Unicode],
        // The same, and `sqlite3`'s text for a log row that is not UTF-8
        // (`gen_store_open_rekey.python_cases`).
        "store_open_rekey_python.jsonl" => &[Python, Unicode],
        "fold.jsonl" => &[Unicode, Pydantic],
        // The cases of `fold.jsonl` whose payload is nested past where
        // `json.loads` stops recursing (`gen_fold.PYTHON_CASES`).
        "fold_python.jsonl" => &[Python, Unicode, Pydantic],
        // The index text is the tokenizer's; a refusal's text is the first
        // line of a pydantic ValidationError.
        "store_write.jsonl"
        | "store_tx.jsonl"
        | "store_docfreq_store.jsonl"
        | "store_docfreq_store_b.jsonl"
        | "store_docfreq_advance.jsonl"
        | "store_records.jsonl"
        | "store_batch.jsonl"
        | "store_records_b.jsonl"
        | "store_records_c.jsonl"
        | "store_records_d.jsonl"
        | "store_records_e.jsonl"
        | "store_returned_posix.jsonl"
        | "store_membership.jsonl"
        | "store_membership_model.jsonl"
        | "membership_migrate_run.jsonl"
        | "membership_migrate_roots.jsonl"
        | "membership_migrate_probe.jsonl"
        | "store_rows_written.jsonl"
        | "store_bulk.jsonl"
        | "store_bulk_prune.jsonl"
        | "store_forget.jsonl" => &[Unicode, Pydantic],
        // quick_check's and FTS5's own words (`gen_index_check`).
        "index_check_sqlite.jsonl" => &[Sqlite],
        // SQLite's words for a schema it cannot read (`gen_doctor_store`).
        "doctor_store_sqlite.jsonl" => &[Sqlite],
        // The index text is the tokenizer's (`gen_store_membership`'s
        // native cases).
        "store_membership_native.jsonl" => &[Unicode],
        // Records read through pydantic models (`gen_store_reads_seams`).
        "store_reads_seams.jsonl" => &[Pydantic],
        // A bulk ranking whose order turns on two `bm25()` scores one unit
        // in the last place apart (`gen_store_reads_seams`).
        "store_reads_seams_platform.jsonl" => &[Platform, Pydantic],
        // `Cursor.fetchmany`'s size check is the release's.
        "store_reads_seams_python.jsonl" => &[Python],
        // Records read through pydantic models (`gen_store_record_reads`).
        "store_record_reads.jsonl" => &[Pydantic],
        // `float()`, `int()`, `tuple()` and `list()` texts
        // (`gen_store_record_reads`).
        "store_record_reads_python.jsonl" => &[Python],
        // Payloads nested near `json.loads`'s recursion budget
        // (`gen_history_rows`).
        "history_rows_python.jsonl" => &[Python],
        // The same budget, and sorts whose answer follows the release's
        // `list.sort`: the pair a TypeError names, the order a NaN leaves
        // (`gen_store_rows`).
        "store_rows_leaves_python.jsonl" => &[Python],
        // `sqlite_errorname`'s table is the release's, and SQLite decides a
        // busy timeout past 32 bits (`gen_store_reads`).
        "store_reads_python.jsonl" => &[Python, Sqlite],
        "models_rows.jsonl" => &[Python, Pydantic],
        // 3.11's realpath walks a link loop otherwise (`gen_fs_realpath`).
        "fs_realpath_python.jsonl" => &[Python],
        // 3.11's strict walk asks the OS where 3.13's raises ENOTDIR at a
        // non-directory followed by `.`, `..` or a separator.
        "fs_realpath_strict_python.jsonl" => &[Python],
        // `BufferedReader.read`'s refusal of a length below -1 and the
        // overflow of `max_bytes + 1`, in the interpreter's words
        // (`gen_fsutil`).
        "fsutil_python.jsonl" => &[Python],
        // `pathlib`'s refusals of a lock path, in the release's words, and
        // the names and suffixes 3.14 reads differently (`gen_fsutil`).
        "fsutil_flock_python.jsonl" => &[Python],
        // The refusals of a path with no name, whose text names the host's
        // path class, `PosixPath` or `WindowsPath` (`gen_fsutil`).
        "fsutil_flock_platform.jsonl" => &[Python, Platform],
        // The probe of a link loop (`gen_location_probe`), as above.
        "location_probe_python.jsonl" => &[Python],
        // `ntpath.realpath`'s Windows walk, 3.13's (`gen_ntrealpath`).
        "ntrealpath_python.jsonl" => &[Python],
        // Every errno number and the C library's text for it, both the
        // platform's (`gen_location_probe`).
        "location_probe_errno.jsonl" => &[Platform],
        // Cited modules resolved through links and names that differ only
        // in case, which macOS folds, and a link loop, on which 3.11 and
        // 3.12's `Path.resolve` raises (`gen_symbols`).
        "symbols_platform.jsonl" => &[Python, Platform],
        // The same by the strict walk's input shape (`gen_gitdir.gated`).
        "gitdir_read_python.jsonl" => &[Python],
        // A link loop, by the standing rule (`gen_identity.gated`).
        "gitfile_identity_python.jsonl" => &[Python],
        // URIs with a bracket: `urlsplit`'s bracketed-host checks
        // (`gen_identity_roots`).
        "identity_roots_python.jsonl" => &[Python],
        // The strict walk of `_git_common` by input shape (`gen_trust.gated`).
        "gitfile_trust_python.jsonl" => &[Python],
        // `_git_common`'s strict walk, a loop, a record past the JSON
        // decoder's recursion limit, by input (`gen_follow.gated`).
        "gitfile_follow_python.jsonl" => &[Python],
        // Pin records read through `ntpath` whose path is rooted without
        // a drive: `ntpath.isabs` is True there in 3.11 and 3.12, False
        // from 3.13 (`gen_follow._nt_gated`).
        "gitfile_pin_text_python.jsonl" => &[Python],
        // A link loop, a record past the JSON decoder's recursion limit,
        // `_git_common`'s strict walk, by input (`gen_discovery.gated`).
        "gitfile_discovery_python.jsonl" => &[Python],
        // A link loop's class name is read as 3.11 and 3.13 read it, but
        // trees holding one are gated by the standing rule.
        "gitconfig_legacy_python.jsonl" => &[Python],
        // `os.major` and `os.minor` are the platform's, and NODEV and a
        // number past `dev_t` the release's (`gen_location_stamps`).
        "location_stamps_platform.jsonl" => &[Python, Platform],
        // `FileIO.seek` of 2**63 is worded by the platform's off_t
        // conversion, alike from 3.11 to 3.14; the NUL alternates entry
        // and the lone surrogate and NUL the spawn refuses are in the
        // POSIX-only `repository_history_readers_posix.jsonl`
        // (`gen_repository_history_readers`).
        "repository_history_readers_platform.jsonl" => &[Platform],
        // A `KeyUnreadableError` whose reason is the C library's `strerror`
        // (`gen_log_keyfiles`).
        "log_keyfiles_darwin.jsonl" => &[Platform],
        // The store `Store.create` makes, the gates of `store_tx.jsonl`
        // (`gen_log_segments`).
        "log_replaced_store.jsonl" => &[Unicode, Pydantic],
        // The ValueError `os.stat` raises for a NUL in a path: "embedded
        // null byte" in 3.11.15, "stat: embedded null character in path"
        // in 3.12.13, 3.13 and 3.14 (`gen_location_stamps`,
        // `gen_origin_gitfiles_machine`).
        "location_stamps_python.jsonl" | "origin_gitfiles_machine_python.jsonl" => &[Python],
        // `nturl2path.url2pathname`, whose text changed within 3.13 and
        // again in 3.14 (`gen_location_leaves`).
        "location_leaves_python.jsonl" => &[Python],
        // `stat.S_ISDIR` refuses a mode wider than the C `mode_t`, 16 bits
        // on macOS and Windows (`gen_location_capture`).
        "location_capture_platform.jsonl" => &[Platform],
        "models_stores.jsonl" => &[Python, Sqlite, Pydantic],
        // `re`'s `\d` and `int` of a hunk count past ASCII or past 4,300
        // digits (`gen_origin_gitfiles`).
        "origin_gitfiles_leaves_python.jsonl" => &[Python],
        // `F_GETPATH` is read on macOS alone, and the trees are asked by
        // names a case- and form-folding file system matches
        // (`gen_origin_gitfiles_machine`).
        "origin_gitfiles_darwin.jsonl" => &[Platform],
        // The restore lock is a directory `flock` on POSIX, a record file
        // and a handle on Windows; the generator runs on POSIX only.
        "store_restore_lock.json" | "store_restore_lock_hold.json" => &[Platform],
        // The `admit` row of a marker nested 70,000 lists deep: whether
        // `json.loads` raises RecursionError there is the interpreter's
        // and the system's (`gen_restore_lock`).
        "store_restore_lock_python.json" => &[Platform, Python],
        // The hold row of a marker nested 70,000 lists deep: whether
        // `json.loads` raises RecursionError there is the interpreter's
        // and the system's (`gen_restore_lock`).
        "store_restore_lock_hold_python.json" => &[Platform, Python],
        // The created store's open, as `store_open_upkeep.jsonl`'s
        // (`gen_restore_rows`).
        "restore_rows.jsonl" => &[Unicode],
        // A record and a log payload nested past where `json.loads` stops
        // recursing (`gen_restore_rows.python_cases`).
        "restore_rows_python.jsonl" => &[Python, Unicode],
        // The rows hold the tokenizer's spelling; the records are built
        // through the models.
        "store_provenance.jsonl" => &[Unicode, Pydantic],
        "history_record.jsonl" => &[Unicode, Pydantic],
        // `printable` escapes by category: every code point through
        // `render_text` (`gen_history_render`).
        "history_render_unicode.jsonl" => &[Unicode],
        // A loose header's size past `int`'s 4,300 digits (`gen_gitobjects`).
        "gitobjects_python.jsonl" => &[Python],
        // Where the linked zlib's `inflate` stops and what it has consumed
        // there (`gen_gitobjects_streams`).
        "gitobjects_streams.jsonl" => &[Zlib],
        // The object reader over damaged streams (`gen_gitobjects_reader`).
        "gitobjects_reader_zlib.jsonl" => &[Zlib],
        // `int()` and `float()` of a recorded stamp or time read non-ASCII
        // digits and spaces from `unicodedata` (`gen_gitsystem_record`).
        "gitsystem_record.jsonl" => &[Unicode],
        // Records nested past 1,000 levels: whether `json.loads` raises
        // RecursionError is the interpreter's (`gen_gitsystem_record`).
        "gitsystem_record_python.jsonl" => &[Python],
        // `str.strip`, `re`'s `\d`, `int` and `str.upper` of text past
        // ASCII (`gen_gitsystem_answers`).
        "gitsystem_answers_unicode.jsonl" => &[Unicode],
        // 3.11's `ntpath.splitdrive` of a separator then a colon; `int`'s
        // digit limit.
        "gitsystem_answers_python.jsonl" => &[Python],
        // What `repr` keeps unescaped is the Unicode data's `isprintable`
        // (`gen_gitsystem_probe`).
        "gitsystem_probe_names_unicode.jsonl" => &[Unicode],
        // `\b` past ASCII is `re`'s `\w` of the Unicode data
        // (`gen_credentials_prefixed`).
        "credentials_prefixed_unicode.jsonl" => &[Unicode],
        // `str.strip`, `str.lower`, `re`'s `\d` and `\w`, `str.isupper`,
        // `isalpha` and `isdigit` of every code point
        // (`gen_credentials_gate`).
        "credentials_gate_unicode.jsonl" => &[Unicode],
        // `re`'s `\s`, `\b` and IGNORECASE past ASCII
        // (`gen_credentials_spans`).
        "credentials_spans_unicode.jsonl" => &[Unicode],
        // A link or folder checked through a folder that cannot be
        // searched: 3.13's `Path.is_dir` raises, 3.14's answers False.
        "gitsystem_probe_python.jsonl" => &[Python],
        // `str.strip` and `gitversion.parse` of git's text past ASCII
        // (`gen_gitsystem_ask`).
        "gitsystem_ask_unicode.jsonl" => &[Unicode],
        // A version part past `int`'s 4,300 digits.
        "gitsystem_ask_python.jsonl" => &[Python],
        // Timeouts that meet `subprocess` and `selectors` internals of the
        // release (`gen_git_process`).
        "git_process_posix_python.jsonl" => &[Python],
        // `shutil.which` before 3.12 always searches the current folder
        // and keeps a PATHEXT entry's trailing dot.
        "gitsystem_which_windows_python.jsonl" => &[Python],
        // A version part past `int`'s 4,300 digits (`gen_gitsystem_sources`).
        "gitsystem_sources_python.jsonl" => &[Python],
        _ => &[],
    }
}

/// The class a file's gates put a test in.
pub fn class_of(gates: &[Gate]) -> &'static str {
    if gates.contains(&Gate::Platform) {
        "iii"
    } else if gates.is_empty() {
        "i"
    } else {
        "ii"
    }
}

/// Why each open gate of `gates` is open, or nothing when every one is shut.
pub fn open_gates(gates: &[Gate]) -> Vec<String> {
    let p = provenance();
    let mut out = Vec::new();
    for gate in gates {
        match gate {
            Gate::Python if p.python != PORT_PYTHON => out.push(format!(
                "files from Python {}, the port reproduces {PORT_PYTHON}",
                p.python
            )),
            Gate::Unicode if p.unicode != PORT_UNICODE => out.push(format!(
                "files from Unicode {}, the port carries {PORT_UNICODE}",
                p.unicode
            )),
            Gate::Zlib if p.zlib != PORT_ZLIB => out.push(format!(
                "files from zlib {}, the port reproduces {PORT_ZLIB}",
                p.zlib
            )),
            Gate::Platform if p.platform != runner_platform() => out.push(format!(
                "files from platform {}, this is {}",
                p.platform,
                runner_platform()
            )),
            Gate::Pydantic if p.pydantic_core != PORT_PYDANTIC_CORE => out.push(format!(
                "files from pydantic-core {}, the port reproduces {PORT_PYDANTIC_CORE}",
                p.pydantic_core
            )),
            Gate::Sqlite if p.sqlite != PORT_SQLITE => out.push(format!(
                "files from SQLite {}, the store fixtures are {PORT_SQLITE}'s",
                p.sqlite
            )),
            _ => {}
        }
    }
    out
}

/// The tally of one test against one golden file.
pub struct Ledger {
    test: String,
    file: String,
    class: &'static str,
    why: Vec<String>,
    compared: usize,
    aside: Vec<String>,
}

impl Ledger {
    pub fn new(test: &str, file: &str) -> Ledger {
        let gates = gates_of(file);
        Ledger {
            test: test.into(),
            file: file.into(),
            class: class_of(gates),
            why: open_gates(gates),
            compared: 0,
            aside: Vec::new(),
        }
    }

    /// True when every gate is shut: a difference fails.
    pub fn strict(&self) -> bool {
        self.why.is_empty()
    }

    /// Records a case already compared: true when the caller must fail it
    /// (it differs and every gate is shut).
    pub fn differs_fatally(&mut self, label: impl Display, same: bool) -> bool {
        if same {
            self.compared += 1;
            return false;
        }
        if self.strict() {
            return true;
        }
        self.set_aside(label.to_string());
        false
    }

    /// Runs one case's assertions. With every gate shut a failing
    /// assertion fails the test; with one open it is printed (the panic
    /// message is the difference) and the case is set aside.
    pub fn case(&mut self, label: impl Display, check: impl FnOnce()) {
        if self.strict() {
            check();
            self.compared += 1;
            return;
        }
        match catch_unwind(AssertUnwindSafe(check)) {
            Ok(()) => self.compared += 1,
            Err(_) => self.set_aside(label.to_string()),
        }
    }

    fn set_aside(&mut self, label: String) {
        eprintln!(
            "NOT COMPARABLE HERE {} {}: {label} differs ({})",
            self.test,
            self.file,
            self.why.join("; ")
        );
        self.aside.push(label);
    }

    /// For a test that gathers a description of each differing cell:
    /// `total` cells were compared and `failures` of them differ. With
    /// every gate shut any failure fails the test.
    pub fn settle(mut self, total: usize, failures: &[String]) {
        assert!(
            !self.strict() || failures.is_empty(),
            "{}: {} failures:\n{}",
            self.file,
            failures.len(),
            failures.join("\n")
        );
        for failure in failures {
            self.set_aside(failure.clone());
        }
        self.compared = total - failures.len();
        record(
            &self.test,
            &self.file,
            self.class,
            self.compared,
            &self.aside,
            &self.why,
        );
    }

    pub fn set_aside_count(&self) -> usize {
        self.aside.len()
    }

    /// Asserts every case of the file was looked at and logs the tally.
    pub fn finish(self, in_file: usize) {
        let looked = self.compared + self.aside.len();
        assert!(looked > 0, "{}: no case checked", self.file);
        assert_eq!(
            looked, in_file,
            "{}: checked {looked} of {in_file} cases",
            self.file
        );
        record(
            &self.test,
            &self.file,
            self.class,
            self.compared,
            &self.aside,
            &self.why,
        );
    }
}

/// `major.minor` of the Python that made the files under test (the
/// headers of the version-gated files record it).
pub fn python_minor() -> String {
    provenance()
        .python
        .splitn(3, '.')
        .take(2)
        .collect::<Vec<_>>()
        .join(".")
}

/// One `PARITY` line: stderr, and `BM_PARITY_LOG` when set.
pub fn record(
    test: &str,
    file: &str,
    class: &str,
    compared: usize,
    aside: &[String],
    why: &[String],
) {
    let p = provenance();
    let line = json!({
        "test": test,
        "file": file,
        "class": class,
        "compared": compared,
        "set_aside": aside.len(),
        "set_aside_cases": aside.iter().take(20).collect::<Vec<_>>(),
        "why": if aside.is_empty() { Value::Null } else { json!(why.join("; ")) },
        "gates_open": why,
        "files": p.source,
    });
    eprintln!(
        "PARITY {test} [{file}, class {class}]: {compared} compared, {} set aside{}",
        aside.len(),
        if aside.is_empty() {
            String::new()
        } else {
            format!(" ({})", why.join("; "))
        }
    );
    if let Some(path) = std::env::var_os("BM_PARITY_LOG") {
        // Tests on threads of one process each append a line: the whole
        // line, newline included, goes in one `write_all` to a file opened
        // for append (`writeln!` to an unbuffered file is two writes, the
        // line and then the newline, which other threads' lines can split),
        // and a process-wide lock takes the writers in turn as well.
        static LOG: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _held = LOG.lock().unwrap_or_else(|e| e.into_inner());
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .expect("BM_PARITY_LOG opens");
        f.write_all(format!("{line}\n").as_bytes())
            .expect("BM_PARITY_LOG takes a line");
    }
}
