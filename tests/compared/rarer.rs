//! What `bd` and a config can say that no size of the dataset holds, written
//! into a copy of the small one.

use serde_json::{json, Value};

use super::Dataset;

/// An hour after the dataset's clock.
const AN_HOUR_ON: &str = "2026-06-01T13:00:00Z";

/// A second badge on a key the first one reads, which goes undrawn where the
/// first is drawn.
const A_BADGE_LOWER_IN_A_CHAIN: &str = r#"
[[badges]]
key = "metadata.stage"
match = ".+"
render = "at some stage"
"#;

impl Dataset {
    pub fn holds_what_is_rarer(&self) {
        self.rewrites_the_bead("Claimed from a pane that has gone", |bead| {
            bead["lease_expires_at"] = json!(AN_HOUR_ON);
        });
        self.rewrites_the_bead("Wait on a bead nobody has", |bead| {
            now_waits_on(bead, "kad-gone", "annex:kad-gone");
        });
        self.rewrites_the_bead("Wait on a bead in a tracker nobody reads", |bead| {
            now_waits_on(bead, "sar-x1y2", "external:sarnath:sar-x1y2");
        });
        self.rewrites_the_bead("Reopen the old crossing", |bead| {
            bead["parent"] = json!("");
        });
        self.rewrites_the_bead(
            "船着き場の灯り 🏮 is lit at dusk — naïve façades included",
            |bead| {
                bead["metadata"] = json!(bead["metadata"].to_string());
            },
        );
        self.rewrites_the_bead("Wait on the bead that holds this one", |bead| {
            bead["status"] = json!("hooked");
        });
        self.rewrites_the_bead("Retire the tidal mooring", |bead| {
            bead["status"] = json!("pinned");
            let row = bead.as_object_mut().expect("a bead is an object");
            row.remove("closed_at");
            row.remove("close_reason");
        });
        self.has_a_project_inside_another();
        self.adds_to_the_config(A_BADGE_LOWER_IN_A_CHAIN);
    }

    /// Every row any read of the tracker prints for the bead `titled` this.
    fn rewrites_the_bead(&self, titled: &str, change: impl Fn(&mut Value)) {
        let mut rewritten = 0;
        for call in self.reads_of("kadath") {
            self.rewrites(&format!("bd/kadath/{call}"), |rows| {
                let rows = rows.as_array_mut().expect("a read prints rows");
                for bead in rows.iter_mut().filter(|bead| bead["title"] == titled) {
                    change(bead);
                    rewritten += 1;
                }
            });
        }
        assert!(rewritten > 0, "no bead is titled {titled:?}");
    }

    /// An empty tracker in a directory of the first project's, and an agent
    /// working there.
    fn has_a_project_inside_another(&self) {
        let home = self.path().join("home/kadath/annex");
        std::fs::create_dir(&home).expect("the directory is ours to make");
        let tracker = self.path().join("bd/annex");
        std::fs::create_dir(&tracker).expect("the directory is ours to make");
        for call in self.reads_of("kadath") {
            std::fs::write(tracker.join(call), "[]").expect("the answer is ours to write");
        }
        let home = json!(home);
        self.adds_to_the_config(&format!(
            "\n[[projects]]\nname = \"annex\"\npath = {home}\nprefix = \"anx\"\n"
        ));
        self.rewrites("herdr/agents/default.json", |listed| {
            let agents = listed["result"]["agents"].as_array_mut();
            let agent = agents
                .expect("herdr lists its agents")
                .iter_mut()
                .find(|agent| agent["title"] == "on nothing")
                .expect("an agent is on nothing");
            agent["cwd"] = home.clone();
            agent["foreground_cwd"] = home;
        });
    }

    fn adds_to_the_config(&self, more: &str) {
        let config = self.path().join("home/.config/beady-eye/config.toml");
        let mut written = std::fs::read_to_string(&config).expect("the dataset has a config");
        written.push_str(more);
        std::fs::write(&config, written).expect("the config is ours to write");
    }
}

fn now_waits_on(bead: &mut Value, before: &str, now: &str) {
    let dependencies = bead["dependencies"].as_array_mut();
    // A brief row has none.
    for dependency in dependencies.into_iter().flatten() {
        if dependency["depends_on_id"] == before {
            dependency["depends_on_id"] = json!(now);
        }
    }
}
