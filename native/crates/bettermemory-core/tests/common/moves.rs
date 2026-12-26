//! What an owner does to the projects of a store: where a memory belongs, what
//! a project is called, and what it is one with.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::paired::{m, Paired, AT};

pub const QUARRY: &str = "P901";
pub const ORCHARD: &str = "P902";
/// Every project.
pub const ALL: &str = "global";

impl Paired {
    /// Two projects that every device has a checkout of.
    pub fn has_projects(&mut self) {
        self.has_clone(QUARRY, "quarry", "01");
        self.has_clone(ORCHARD, "orchard", "02");
    }

    /// The project `id` here, a checkout of the repository `name`, which has the
    /// commit that `digits` are the start of.
    pub fn has_clone(&mut self, id: &str, name: &str, digits: &str) {
        self.has_project(id, name);
        let seen = json!({"project": id, "commit_id": digits.repeat(20), "arrival": 1,
            "source": "sighting", "fingerprint": null});
        self.put("project_witness", &seen);
        let remote = json!({"project": id, "remote_key": format!("example.test/a/{name}")});
        self.put("project_remote", &remote);
    }

    /// A project that shows nothing.
    pub fn has_project(&mut self, id: &str, name: &str) {
        self.put("project", &row(id, name, None));
    }

    /// The home that the memory `n` is written with.
    pub fn is_of(&mut self, n: u64, project: &str) {
        let home = json!({"record_id": m(n), "kind": "memory", "project": project,
            "checkout": null, "rule": "caller", "decided": "2001-01-01T00:00:00Z"});
        self.put("home", &home);
    }

    /// What `memory move` and `memory_update(everywhere=...)` write.
    pub fn moves(&mut self, id: &str, project: &str, at: &str) {
        let home = json!({"record_id": id, "kind": "memory", "project": project,
            "checkout": null, "rule": "caller|declaration:x:move",
            "decided": "2001-01-01T00:00:00Z"});
        self.put_at("home", &home, at);
    }

    pub fn renames(&mut self, id: &str, name: &str, at: &str) {
        let into = self.said_of(id, "merged_into");
        self.put_at("project", &row(id, name, into.as_deref()), at);
    }

    /// `project merge` and `project unjoin`.
    pub fn joins(&mut self, id: &str, into: Option<&str>, at: &str) {
        let name = self.said_of(id, "name").expect("a name");
        self.put_at("project", &row(id, &name, into), at);
    }

    fn said_of(&self, id: &str, column: &str) -> Option<String> {
        let sql = format!("SELECT coalesce({column}, '') FROM projects WHERE id = '{id}'");
        let found = self.texts(&sql).into_iter().next();
        found.filter(|text| !text.is_empty())
    }

    /// The name of the project each memory is in, or that it is for all. One
    /// that came with no project is in none on the device it is from.
    pub fn places(&self) -> BTreeMap<String, String> {
        let rows = self.texts(
            "WITH RECURSIVE at(record_id, id) AS (SELECT record_id, project FROM homes \
             WHERE kind = 'memory' UNION SELECT at.record_id, p.merged_into FROM at \
             JOIN projects p ON p.id = at.id WHERE p.merged_into IS NOT NULL) \
             SELECT at.record_id || ' ' || coalesce(p.name, at.id) FROM at \
             LEFT JOIN projects p ON p.id = at.id WHERE p.merged_into IS NULL \
             AND coalesce(p.name, '') NOT LIKE 'unknown, from %' AND (at.record_id IN (SELECT id FROM memories) \
             OR at.record_id IN (SELECT id FROM tombstones))",
        );
        let pair = |row: &String| row.split_once(' ').map(|(a, b)| (a.into(), b.into()));
        rows.iter().filter_map(pair).collect()
    }

    /// Is a memory in the project `id`, or in one that is merged into it?
    pub fn is_used(&self, id: &str) -> bool {
        let sql = "SELECT h.project || coalesce(' ' || p.merged_into, '') FROM homes h \
                   LEFT JOIN projects p ON p.id = h.project WHERE h.kind = 'memory' \
                   AND (h.record_id IN (SELECT id FROM memories) \
                   OR h.record_id IN (SELECT id FROM tombstones))";
        self.texts(sql).iter().any(|of| of.contains(id))
    }

    /// All that the store says of its projects, for a test that fails.
    pub fn of_projects(&self) -> String {
        let rows = self.texts(
            "SELECT id || ' ' || name || ' in ' || coalesce(merged_into, 'none') FROM projects \
             UNION ALL SELECT file_id || ' is ' || project FROM project_files \
             UNION ALL SELECT record_id || ' in ' || project FROM homes \
             UNION ALL SELECT ts || ' ' || kind || ' ' || payload FROM log \
             WHERE kind IN ('project_said', 'project_put', 'home_put', 'project_merged', \
             'project_unmerged')",
        );
        rows.join("\n")
    }

    pub fn place(&self, n: u64) -> String {
        self.places().remove(&m(n)).unwrap_or_default()
    }
}

fn row(id: &str, name: &str, into: Option<&str>) -> Value {
    json!({"id": id, "name": name, "merged_into": into, "provisional": null,
        "parent": null, "tenant": null, "folder": 0, "boundary": 0, "minted": AT})
}
