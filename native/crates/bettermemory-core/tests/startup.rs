//! `startup`: the trial entry's `--user` as a process, on a home of its
//! own: what it reads, what it makes, the stores it refuses and the line
//! it ends in. The expectations are what `bettermemory serve` did on equal
//! homes (its tracebacks are one line here: the module's stated
//! differences).
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{json, Value};

/// A home of its own, removed when dropped.
struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Home {
    fn new() -> Home {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("bm-startup-{}-{n}", std::process::id());
        let root = std::env::temp_dir().canonicalize().unwrap().join(name);
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("home")).unwrap();
        fs::create_dir_all(root.join("work")).unwrap();
        Home(root)
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.at(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Where the config directory is on this system.
    fn config_dir(&self) -> PathBuf {
        self.at(if cfg!(target_os = "macos") {
            "home/Library/Application Support/bettermemory"
        } else {
            "home/.config/bettermemory"
        })
    }

    fn config(&self, text: &str) {
        fs::create_dir_all(self.config_dir()).unwrap();
        fs::write(self.config_dir().join("config.toml"), text).unwrap();
    }

    /// One process: the handshake, then `calls`; its output once it ended.
    fn run(&self, env: &[(&str, &str)], calls: &[(&str, Value)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_bettermemory-stdio"));
        command
            .arg("--user")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.at("home"))
            .current_dir(self.at("work"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in env {
            command.env(name, value.replace('@', self.0.to_str().unwrap()));
        }
        let mut child = command.spawn().unwrap();
        let mut to = child.stdin.take().unwrap();
        let mut lines = vec![
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "tester", "version": "7"}}}),
        ];
        for (n, (tool, arguments)) in calls.iter().enumerate() {
            lines.push(
                json!({"jsonrpc": "2.0", "id": n + 1, "method": "tools/call",
                "params": {"name": tool, "arguments": arguments}}),
            );
        }
        for line in lines {
            // A start that ended reads nothing.
            if writeln!(to, "{line}").is_err() {
                break;
            }
        }
        drop(to);
        child.wait_with_output().unwrap()
    }

    /// The one line a refused start ends in, with this home as `@`.
    fn refused(&self, env: &[(&str, &str)]) -> String {
        let out = self.run(env, &[]);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        self.stderr(&out).lines().last().unwrap().to_owned()
    }

    fn stderr(&self, out: &Output) -> String {
        String::from_utf8_lossy(&out.stderr).replace(self.0.to_str().unwrap(), "@")
    }

    fn served(&self, env: &[(&str, &str)], store: &str) -> String {
        let out = self.run(env, &[]);
        let said = self.stderr(&out);
        assert!(out.status.success(), "{said}");
        assert!(self.at(store).join("memory.sqlite").is_file(), "{said}");
        assert!(
            said.ends_with(&format!(
                "[INFO] bettermemory: memory directory: @/{store}\n"
            )),
            "{said}"
        );
        said
    }
}

/// The JSON of the reply to request `id`.
fn answer(out: &Output, id: u64) -> Value {
    let reply = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|m| m["id"] == id)
        .unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_first_run_makes_the_config_and_the_home_store_and_says_so_once() {
    let home = Home::new();
    let said = home.served(&[], "home/.claude-memory");
    let config = home.config_dir().join("config.toml");
    let shown = config
        .to_str()
        .unwrap()
        .replace(home.0.to_str().unwrap(), "@");
    assert!(said.starts_with(&format!(
        "[bettermemory] created default config at {shown}\n"
    )));
    let store = home.at("home/.claude-memory");
    assert_eq!((mode(&config), mode(&store)), (0o600, 0o700));
    assert_eq!(mode(&store.join("memory.sqlite")), 0o600);
    // Closed whole: the log folded back into the file.
    assert!(!store.join("memory.sqlite-wal").exists());
    assert!(fs::read_dir(home.config_dir().join("keys"))
        .unwrap()
        .next()
        .is_some());
    let again = home.served(&[], "home/.claude-memory");
    assert!(!again.contains("created default config"), "{again}");
}

#[test]
fn what_one_run_writes_the_next_run_finds() {
    let home = Home::new();
    let review = json!({"unsafe": 0, "secret": 0, "standing": 0});
    let made = home.run(
        &[],
        &[(
            "memory_write",
            json!({"content": "The queue drains at night.", "scopes": ["ops"], "review": review}),
        )],
    );
    let id = answer(&made, 1)["id"].clone();
    let found = home.run(&[], &[("memory_show", json!({"id": id}))]);
    assert_eq!(answer(&found, 1)["body"], "The queue drains at night.\n");
}

#[test]
fn the_directory_is_the_variable_then_the_config_then_the_project_then_the_home() {
    let home = Home::new();
    fs::create_dir_all(home.at("work/.claude-memory")).unwrap();
    home.served(&[], "work/.claude-memory");
    home.config("[storage]\ncwd_store = false\n");
    home.served(&[], "home/.claude-memory");
    home.config("[storage]\ndirectory = \"~/named\"\n");
    home.served(&[], "home/named");
    home.served(&[("BETTERMEMORY_DIR", "")], "home/named");
    home.served(&[("BETTERMEMORY_DIR", "~/env")], "home/env");
    home.served(&[("BETTERMEMORY_DIR", "rel/../env")], "work/env");
}

#[test]
fn a_link_is_followed_before_the_parent_after_it() {
    let home = Home::new();
    fs::create_dir_all(home.at("real/deep")).unwrap();
    std::os::unix::fs::symlink(home.at("real/deep"), home.at("ln")).unwrap();
    home.served(&[("BETTERMEMORY_DIR", "@/ln/../s")], "real/s");
}

#[test]
fn the_keys_and_the_state_go_where_their_variables_say() {
    let home = Home::new();
    let env = [
        ("BETTERMEMORY_KEYS_DIR", "~/k"),
        ("BETTERMEMORY_STATE_DIR", "@/st"),
        ("XDG_CONFIG_HOME", "@/xc"),
    ];
    home.served(&env, "home/.claude-memory");
    assert!(home.at("home/k").is_dir());
    assert!(home.at("xc/bettermemory/config.toml").is_file());
    assert!(!home.at("xc/bettermemory/keys").exists());
    assert!(!home.at("home/.local").exists());
    // A relative XDG directory is no directory.
    let home = Home::new();
    home.served(&[("XDG_CONFIG_HOME", "xc")], "home/.claude-memory");
    assert!(home.config_dir().join("keys").is_dir());
}

#[test]
fn an_unmigrated_v8_directory_is_refused_and_left_alone() {
    let home = Home::new();
    home.write("v8/.events.jsonl", "");
    assert_eq!(
        home.refused(&[("BETTERMEMORY_DIR", "@/v8")]),
        "bettermemory: @/v8 holds a bettermemory 8 store and no memory.sqlite; run \
         `bettermemory migrate v8` to import it (with the Claude Code plugin, `uvx \
         bettermemory@latest migrate v8`, or `uvx bettermemory==X migrate v8` for a release \
         candidate X); the 8.x files are left as they are"
    );
    assert_eq!(fs::read_dir(home.at("v8")).unwrap().count(), 1);
}

const V8_NAME: &str = "2026-01-01-odd-01m3dkqk58cthcc16kv6s5w7ag.md";

fn unfinished(store: &str) -> String {
    format!(
        "bettermemory: @/{store} holds a bettermemory 8 store, and memory.sqlite beside it holds \
         none of it: its import did not finish; run `bettermemory migrate v8` to finish it (with \
         the Claude Code plugin, `uvx bettermemory@latest migrate v8`, or `uvx bettermemory==X \
         migrate v8` for a release candidate X); the 8.x files are left as they are"
    )
}

/// What a stopped import left beside 8.x memories reads as a store that
/// lost them all, so none is served: a whole store with no record, a file
/// with a store's tables and no row, and an empty one.
#[test]
fn a_store_whose_import_did_not_finish_is_refused() {
    let home = Home::new();
    let store = &[("BETTERMEMORY_DIR", "@/v8")];
    home.served(store, "v8");
    home.write(&format!("v8/{V8_NAME}"), "\u{feff}not frontmatter");
    assert_eq!(home.refused(store), unfinished("v8"));

    let file = home.at("v8/memory.sqlite");
    let whole = rusqlite::Connection::open(&file).unwrap();
    let texts: Vec<String> = whole
        .prepare(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name IN \
             ('meta', 'log', 'memories', 'tombstones', 'episodes')",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    drop(whole);
    for tables in [texts, Vec::new()] {
        for name in ["memory.sqlite", "memory.sqlite-wal", "memory.sqlite-shm"] {
            let _ = fs::remove_file(home.at("v8").join(name));
        }
        let made = rusqlite::Connection::open(&file).unwrap();
        for text in &tables {
            made.execute_batch(text).unwrap();
        }
        drop(made);
        if tables.is_empty() {
            fs::write(&file, "").unwrap();
        }
        assert_eq!(home.refused(store), unfinished("v8"), "{tables:?}");
    }
}

/// Each record 8.x keeps is one that waits; an event log, another
/// program's page and a damaged name are none.
#[test]
fn only_an_8x_record_keeps_an_empty_store_from_being_served() {
    let id = "01M3DKQK58CTHCC16KV6S5W7AG";
    let page = |id: &str| format!("---\r\nscopes: [a]\r\nid: '{id}' \r\n---\r\nWords.\n");
    let waits = vec![
        (V8_NAME.to_owned(), String::new()),
        ("renamed.md".to_owned(), page(id)),
        (".tombstones/x.tombstone.md".to_owned(), String::new()),
        ("episodes/2026-01/x.md".to_owned(), String::new()),
    ];
    let none = vec![
        ("notes.md".to_owned(), page("42")),
        ("late.md".to_owned(), format!("---\n---\nid: {id}\n")),
        ("plain.md".to_owned(), format!("id: {id}\n")),
        (".md".to_owned(), page(id)),
        (".tombstones/x.md".to_owned(), String::new()),
        ("episodes/x.md".to_owned(), String::new()),
    ];
    let store = &[("BETTERMEMORY_DIR", "@/v8")];
    for (waiting, files) in [(true, waits), (false, none)]
        .into_iter()
        .flat_map(|(w, files)| files.into_iter().map(move |f| (w, f)))
    {
        let home = Home::new();
        home.served(store, "v8");
        // What marks the directory as one 8.x kept.
        home.write("v8/.events.jsonl", "");
        home.write(&format!("v8/{}", files.0), &files.1);
        if waiting {
            assert_eq!(home.refused(store), unfinished("v8"), "{}", files.0);
        } else {
            home.served(store, "v8");
        }
    }
}

#[test]
fn a_store_that_holds_a_record_is_served_beside_8x_files() {
    let home = Home::new();
    let store = &[("BETTERMEMORY_DIR", "@/v8")];
    let written = json!({"content": "The queue drains at night.", "scopes": ["ops"],
                         "review": {"unsafe": 0, "secret": 0, "standing": 0}});
    home.run(store, &[("memory_write", written)]);
    home.write(&format!("v8/{V8_NAME}"), "");
    home.served(store, "v8");
}

/// A store whose log names the directory took its import: it is empty
/// because the files were.
#[test]
fn an_empty_store_that_took_its_import_waits_for_nothing() {
    use bettermemory_core::store::unfinished::never_imported;
    let home = Home::new();
    home.write(&format!("v8/{V8_NAME}"), "");
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE memories (id); CREATE TABLE tombstones (id); CREATE TABLE episodes (id);
         CREATE TABLE log (kind TEXT, payload TEXT)",
    )
    .unwrap();
    let file = home.at("v8/memory.sqlite");
    let waits = |kind: &str, payload: &str| {
        conn.execute("INSERT INTO log VALUES (?, ?)", [kind, payload])
            .unwrap();
        never_imported(&conn, &file).unwrap()
    };
    let named = json!({"source": home.at("v8")}).to_string();
    assert!(waits("migrate_v8", "not json"));
    assert!(waits("migrate_v8", "[]"));
    assert!(waits("migrate_v8", "{\"source\": \"/elsewhere\"}"));
    assert!(waits("rekey", &named));
    assert!(!waits("migrate_v8", &named));
}

#[test]
fn a_bundle_and_a_file_that_is_no_store_are_refused_unchanged() {
    let home = Home::new();
    home.write("b/manifest.json", "{\"format\": \"bettermemory.backup\"}");
    home.write("b/memory.sqlite", "x");
    assert!(home
        .refused(&[("BETTERMEMORY_DIR", "@/b")])
        .contains("backup bundle"));
    home.write("g/memory.sqlite", &"not a store at all".repeat(100));
    let line = home.refused(&[("BETTERMEMORY_DIR", "@/g")]);
    assert!(
        line.starts_with("bettermemory: @/g/memory.sqlite"),
        "{line}"
    );
    let kept = fs::read_to_string(home.at("g/memory.sqlite")).unwrap();
    assert_eq!(kept, "not a store at all".repeat(100));
}

#[test]
fn a_config_that_does_not_load_opens_no_store() {
    for (text, why) in [
        ("[storage\n", "malformed config in"),
        (
            "[storage]\ndirectory = 3\n",
            "[storage] directory = 3 must be a string path",
        ),
    ] {
        let home = Home::new();
        home.config(text);
        let line = home.refused(&[]);
        assert!(
            line.starts_with("bettermemory: the config does not load: ") && line.contains(why),
            "{line}"
        );
        assert!(!home.at("home/.claude-memory").exists());
    }
}

#[test]
fn a_key_that_cannot_be_read_is_not_replaced() {
    let home = Home::new();
    home.served(&[], "home/.claude-memory");
    let keys = home.config_dir().join("keys");
    let key = fs::read_dir(&keys)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "key"))
        .unwrap();
    // A link to a key on a volume that is not mounted, which root cannot
    // read either.
    fs::remove_file(&key).unwrap();
    std::os::unix::fs::symlink(home.at("gone/key"), &key).unwrap();
    let line = home.refused(&[]);
    assert!(
        line.contains("is there and cannot be read")
            && line.ends_with("make it readable and run the command again"),
        "{line}"
    );
    assert!(fs::symlink_metadata(&key).unwrap().file_type().is_symlink());
}

#[test]
fn a_lost_key_is_replaced_and_said_so_once() {
    let home = Home::new();
    let said = home.served(&[], "home/.claude-memory");
    assert!(!said.contains("WARNING"), "{said}");
    let keys = home.config_dir().join("keys");
    for entry in fs::read_dir(&keys).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "key") {
            fs::remove_file(path).unwrap();
        }
    }
    let said = home.served(&[], "home/.claude-memory");
    let warned: Vec<&str> = said.lines().filter(|l| l.contains("[WARNING]")).collect();
    let [line] = warned[..] else {
        panic!("{said}");
    };
    let start = "bettermemory.store: store @/home/.claude-memory/memory.sqlite was opened \
                 without its key (fingerprint ";
    assert!(line.contains(start), "{line}");
    assert!(line.contains("); a new key ") && line.ends_with(" was written and the log rekeyed"));
    let said = home.served(&[], "home/.claude-memory");
    assert!(!said.contains("WARNING"), "{said}");
}

/// A copy of the store's folder under the same keys is served for reading
/// only, as said once at the start; the first store still writes.
#[test]
fn a_copied_folder_is_read_and_never_written() {
    let home = Home::new();
    let write = |body: &str| {
        let review = json!({"relation": {}, "unsafe": 0.0, "secret": 0.0, "standing": 0.0});
        (
            "memory_write",
            json!({"content": body, "scopes": ["tools"], "review": review}),
        )
    };
    let search = ("memory_search", json!({"query": "queue"}));
    home.run(&[], &[write("The queue is drained at noon.")]);
    let first = home.at("home/.claude-memory");
    let copy = home.at("copy");
    fs::create_dir(&copy).unwrap();
    for entry in fs::read_dir(&first).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), copy.join(entry.file_name())).unwrap();
    }
    let rows = |dir: &Path| -> i64 {
        rusqlite::Connection::open(dir.join("memory.sqlite"))
            .unwrap()
            .query_row("SELECT count(*) FROM log", [], |r| r.get(0))
            .unwrap()
    };
    let before = rows(&copy);
    let at_copy = [("BETTERMEMORY_DIR", "@/copy")];
    let said = home.served(&at_copy, "copy");
    let warned: Vec<&str> = said.lines().filter(|l| l.contains("[WARNING]")).collect();
    let [line] = warned[..] else {
        panic!("{said}");
    };
    let start = "bettermemory.store: store @/copy/memory.sqlite: the key ring under ";
    assert!(line.contains(start), "{line}");
    assert!(
        line.contains("every open of this file is read-only"),
        "{line}"
    );
    let out = home.run(&at_copy, &[search, write("A row for the copy.")]);
    assert!(answer(&out, 1).to_string().contains("drained at noon"));
    let replies = String::from_utf8_lossy(&out.stdout);
    assert!(
        replies.contains("\"Error executing tool memory_write\""),
        "{replies}"
    );
    assert_eq!(rows(&copy), before);
    let kept = rows(&first);
    home.run(&[], &[write("Invoices are sent on the first.")]);
    assert!(rows(&first) > kept);
}

/// The facts file gone and the id file kept: a new id naming the old one,
/// with no facts to say what it was.
#[test]
fn a_machine_whose_facts_are_lost_is_recorded_without_them() {
    let home = Home::new();
    let state = [("BETTERMEMORY_STATE_DIR", "@/state")];
    let search = [("memory_search", json!({"query": "queue"}))];
    home.run(&state, &search);
    fs::remove_file(home.at("state/machine.json")).unwrap();
    home.run(&state, &search);
    let file = home.at("home/.claude-memory/memory.sqlite");
    let cloned: String = rusqlite::Connection::open(file)
        .unwrap()
        .query_row(
            "SELECT payload FROM log WHERE kind = 'machine_cloned'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let cloned: Value = serde_json::from_str(&cloned).unwrap();
    assert!(cloned["old"].is_string() && cloned["seen"].is_object());
    assert_eq!(cloned["recorded"], Value::Null, "{cloned}");
}

#[test]
fn a_directory_that_is_not_utf8_is_refused_not_ignored() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let home = Home::new();
    let out = Command::new(env!("CARGO_BIN_EXE_bettermemory-stdio"))
        .arg("--user")
        .env_clear()
        .env("HOME", home.at("home"))
        .env("BETTERMEMORY_DIR", OsStr::from_bytes(b"/tmp/\xff"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(home.stderr(&out).contains("is not UTF-8"));
    assert!(!home.at("home/.claude-memory").exists());
}

/// What an older store's start is asked: `n` memories written, then the
/// homes taken away, as a store from before the membership model has none.
/// Answers the store's file.
fn unhomed(home: &Home, n: usize) -> PathBuf {
    let review = json!({"unsafe": 0, "secret": 0, "standing": 0});
    let calls: Vec<(&str, Value)> = (0..n)
        .map(|i| {
            let content = format!("The queue {i} drains.");
            (
                "memory_write",
                json!({"content": content, "scopes": ["ops"], "review": review}),
            )
        })
        .collect();
    let out = home.run(&[], &calls);
    for i in 1..=n {
        assert!(answer(&out, i as u64)["id"].is_string());
    }
    let file = home.at("home/.claude-memory/memory.sqlite");
    let conn = rusqlite::Connection::open(&file).unwrap();
    assert_eq!(conn.execute("DELETE FROM homes", []).unwrap(), n);
    file
}

/// Each row of the tables a migration writes, and the log's length.
fn held(file: &Path) -> Vec<String> {
    let conn = rusqlite::Connection::open(file).unwrap();
    let mut out = Vec::new();
    for table in [
        "homes",
        "projects",
        "checkouts",
        "checkout_views",
        "project_witnesses",
        "proposals",
        "log",
    ] {
        let mut asked = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
        let wide = asked.column_count();
        let mut rows = asked.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let cells: Vec<_> = (0..wide)
                .map(|i| format!("{:?}", row.get_ref(i).unwrap()))
                .collect();
            out.push(format!("{table}: {}", cells.join("|")));
        }
    }
    out
}

fn homes(file: &Path) -> i64 {
    rusqlite::Connection::open(file)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM homes", [], |r| r.get(0))
        .unwrap()
}

const MIGRATED: &str = "[INFO] bettermemory: membership migrated: ";

#[test]
fn a_store_with_records_no_project_holds_is_migrated_once() {
    let home = Home::new();
    let file = unhomed(&home, 2);
    let said = home.stderr(&home.run(&[], &[]));
    assert_eq!(said.matches(MIGRATED).count(), 1, "{said}");
    assert!(said.contains(" 2 records homed (2 memories, "), "{said}");
    assert!(!said.contains("WARNING"), "{said}");
    assert_eq!(homes(&file), 2);
    // A store with nothing left to do is not migrated again.
    let was = held(&file);
    let said = home.stderr(&home.run(&[], &[]));
    assert!(!said.contains(MIGRATED), "{said}");
    assert_eq!(held(&file), was);
}

#[test]
fn a_migration_killed_at_any_moment_is_done_whole_by_the_next_start() {
    let home = Home::new();
    let file = unhomed(&home, 40);
    let was = held(&file);
    let kept = home.at("kept.sqlite");
    let conn = rusqlite::Connection::open(&file).unwrap();
    conn.execute("VACUUM INTO ?1", [kept.to_str().unwrap()])
        .unwrap();
    drop(conn);
    let (mut before, mut after) = (0, 0);
    for step in 0..24 {
        for end in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{end}", file.display()));
        }
        fs::copy(&kept, &file).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_bettermemory-stdio"))
            .arg("--user")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", home.at("home"))
            .current_dir(home.at("work"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(step * 8));
        child.kill().unwrap();
        child.wait().unwrap();
        // All of it or none of it.
        match homes(&file) {
            0 => {
                before += 1;
                assert_eq!(held(&file), was, "killed after {} ms", step * 8);
            }
            40 => after += 1,
            n => panic!("{n} of 40 homes after {} ms", step * 8),
        }
        let out = home.run(&[], &[]);
        assert!(out.status.success(), "{}", home.stderr(&out));
        assert_eq!(homes(&file), 40);
    }
    eprintln!("{before} killed before the commit, {after} after it");
    assert!(before > 0);
}
