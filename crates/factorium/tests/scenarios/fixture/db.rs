//! States of the database no `App` call can make: what an older binary or
//! older code left in it, a dead letter, a disk that refuses. Each is named
//! for the state it makes, and each is made through one tool, rusqlite.

use super::World;

impl World {
    /// The world's database, as one more program on it would open it.
    pub(super) fn sql(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.db).unwrap()
    }

    /// Runs `script` on the database: a migration as its owner would run it.
    pub fn migrate(&self, script: &str) {
        self.sql().execute_batch(script).unwrap();
    }

    /// The disk refuses to record events of `kind` while `refuses`, as a
    /// full disk or a failing one would: the write is aborted.
    pub fn disk_refuses(&self, kind: &str, refuses: bool) {
        let db = self.sql();
        db.execute_batch("DROP TRIGGER IF EXISTS refuses").unwrap();
        if refuses {
            let sql = format!(
                "CREATE TRIGGER refuses BEFORE INSERT ON events WHEN NEW.kind = '{kind}' \
                 BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END"
            );
            db.execute_batch(&sql).unwrap();
        }
    }

    /// The store no longer reads: a column the code reads is not there, as
    /// on a database an older binary left that a newer one cannot read.
    /// `column` of the events is the one not there; any other gone before is back.
    pub fn store_reads_fail(&self, column: &str) {
        for c in ["data", "kind"] {
            let gone = format!("{c}_before");
            let there: bool = self.sql().prepare(&format!("SELECT {gone} FROM events LIMIT 0")).is_ok();
            if there {
                self.migrate(&format!("ALTER TABLE events RENAME COLUMN {gone} TO {c};"));
            }
        }
        self.migrate(&format!("ALTER TABLE events RENAME COLUMN {column} TO {column}_before;"));
    }

    /// A newer binary, a CLI call of it, appended an event of `kind`, which
    /// this code does not know, to an issue's stream (`DecidedNumbered`,
    /// v0.1.83, factorium#252).
    pub fn an_event_a_newer_binary_wrote(&self, kind: &str) {
        self.migrate(&format!(
            "INSERT INTO events (id, stream, version, kind, type_version, data, meta) \
             SELECT lower(hex(randomblob(16))), stream, MAX(version) + 1, '{kind}', 1, '{{}}', meta \
             FROM events WHERE stream = (SELECT stream FROM events WHERE kind = 'IssueOpened' LIMIT 1);"
        ));
    }

    /// Every stream has a snapshot older code left, of no use to this code.
    pub fn snapshots_older_code_left(&self) {
        self.migrate(
            "INSERT OR REPLACE INTO snapshots (stream, version, code, state) \
             SELECT stream, MAX(version), 'older', 'null' FROM events GROUP BY stream;",
        );
    }

    /// Each stream of `aggregate` has a snapshot kept by its code, "1",
    /// whose state does not read as its aggregate's: a field of another
    /// type, as a stored shape of another version would have it.
    pub fn snapshots_that_do_not_read(&self, aggregate: &str) {
        self.migrate(&format!(
            "INSERT OR REPLACE INTO snapshots (stream, version, code, state) \
             SELECT stream, MAX(version), '1', json_object('name', 5) \
             FROM events WHERE stream LIKE '{aggregate}/%' GROUP BY stream;"
        ));
    }

    /// The notices have a snapshot kept by code "1", before a notice sent
    /// kept its notice: each ask's card by its ask alone (v0.1.176).
    pub fn notices_snapshot_kept_before_each_notice_was(&self) {
        self.migrate(
            "INSERT OR REPLACE INTO snapshots (stream, version, code, state) \
             SELECT stream, MAX(version), '1', json_object('sent', json((SELECT json_group_object(json_extract(data, '$.key'), \
                 json_object('at', json_extract(data, '$.sent.at'), 'message_id', json_extract(data, '$.sent.message_id'), \
                     'ask', json(json_extract(data, '$.sent.notice.Ask')))) \
                 FROM events WHERE kind = 'NoticeSent' AND json_extract(data, '$.sent.notice.Ask') IS NOT NULL))) \
             FROM events WHERE stream LIKE 'notices/%' GROUP BY stream;",
        );
    }

    /// Each human item's notice sent as a binary before each notice was kept it (ADR 0025):
    /// its send by its key alone, never queued; no snapshot to read.
    pub fn human_notices_kept_before_each_notice_was(&self) {
        let db = self.sql();
        let stripped = db
            .execute(
                "UPDATE events SET data = json_remove(data, '$.sent.notice') WHERE kind = 'NoticeSent' \
                 AND json_extract(data, '$.key') LIKE 'human:%'",
                [],
            )
            .unwrap();
        let unqueued = db
            .execute("DELETE FROM events WHERE kind = 'Queued' AND json_extract(data, '$.key') LIKE 'human:%'", [])
            .unwrap();
        assert!(stripped > 0 && unqueued > 0, "{stripped} sent, {unqueued} queued");
        db.execute("DELETE FROM snapshots", []).unwrap();
    }

    /// Each line has a snapshot kept by code `code` that says it last moved
    /// at `moved`, ms, and holds nothing.
    pub fn line_snapshots_kept_by(&self, code: &str, moved: i64) {
        self.migrate(&format!(
            "INSERT OR REPLACE INTO snapshots (stream, version, code, state) \
             SELECT stream, MAX(version), '{code}', json_object('unpromoted', json_array(), 'uncut', json_array(), \
                 'promoted', NULL, 'red', NULL, 'version', NULL, 'cut_failed', NULL, 'held', NULL, 'moved', {moved}) \
             FROM events WHERE stream IN (SELECT stream FROM events WHERE kind = 'Landed') GROUP BY stream;"
        ));
    }

    /// The issues' comments as the first version of their event wrote them:
    /// text alone, no author nor time.
    pub fn comments_as_their_first_version_wrote_them(&self) {
        self.migrate(
            "UPDATE events SET type_version = 1, data = json_object('text', json_extract(data, '$.text')) \
             WHERE kind = 'IssueCommented'; DELETE FROM snapshots;",
        );
    }

    /// Decided records as the code before factorium#243 wrote them: no
    /// numbers, and no sequence that gave any.
    pub fn records_as_code_before_243_wrote_them(&self) {
        self.migrate(
            "DELETE FROM events WHERE kind IN ('NumbersGiven', 'NumbersPlaced', 'DecidedNumbered'); \
             UPDATE events SET data = json_remove(data, '$.decided') \
             WHERE kind IN ('IssueOpened', 'IssueEdited', 'IssueCommented'); DELETE FROM snapshots;",
        );
    }

    /// What a waiting worker heard as the code before factorium#161 kept
    /// it: a copy of the comment `text` on the worker, by `worker.hear`.
    pub fn heard_as_code_before_161_kept_it(&self, text: &str) {
        let script = format!(
            "INSERT INTO events (id, stream, version, kind, type_version, data, meta) \
             SELECT lower(hex(randomblob(16))), stream, MAX(version) + 1, 'WorkerHeard', 1, \
                 json_object('text', '{text}', 'at', 0), json_set(meta, '$.command', 'worker.hear') \
             FROM events WHERE stream = (SELECT stream FROM events WHERE kind = 'WorkerWaits'); \
             DELETE FROM snapshots;"
        );
        self.migrate(&script);
    }

    /// The watch's start as an older binary recorded it: no rules.
    pub fn watch_started_as_an_older_binary_wrote_it(&self) {
        self.migrate(
            "UPDATE events SET data = json_remove(data, '$.rules', '$.data.rules') WHERE kind = 'WatchStarted'; \
             DELETE FROM snapshots;",
        );
    }

    /// Sessions as code before backends were recorded (ADR 0070) wrote
    /// them: each worker's, the watch's and each owner chat's start names
    /// no backend; they were all opened on `factorium-orca`.
    pub fn sessions_as_code_before_backends_wrote_them(&self) {
        self.migrate(
            "UPDATE events SET data = json_remove(data, '$.backend', '$.data.backend') \
             WHERE kind IN ('WorkerStarted', 'WatchStarted', 'Opened'); DELETE FROM snapshots;",
        );
    }

    /// Blocks as the code before factorium#285 wrote them: no why.
    pub fn blocks_as_code_before_285_wrote_them(&self) {
        self.migrate(
            "UPDATE events SET data = json_remove(data, '$.why') WHERE kind = 'BlockedBy'; DELETE FROM snapshots;",
        );
    }

    /// Each issue as idle work filed it while it filed one a task: its one
    /// `task`, of `kind`, its file the issue's title.
    pub fn single_tasks_as_code_before_the_list_filed_them(&self, kind: &str) {
        self.migrate(&format!(
            "UPDATE events SET data = json_set(data, '$.task', json_object('kind', '{kind}', 'files', \
             json_array(json_extract(data, '$.title')))) WHERE kind = 'IssueOpened'; DELETE FROM snapshots;"
        ));
    }

    /// The kit as the code before factorium#291 set it, in place of its one
    /// event (a pin's): in order, with models, the same engine twice
    /// (`codex --first`, then `codex --second`).
    pub fn kit_as_code_before_291_set_it(&self) {
        self.migrate(
            "UPDATE events SET kind = 'KitSet', data = json_object('entries', json_array(\
                 json_object('harness', 'codex', 'command', 'codex --first', 'model', 'm'), \
                 json_object('harness', 'codex', 'command', 'codex --second', 'model', NULL))) \
             WHERE kind = 'CheckoutPinned'; DELETE FROM snapshots;",
        );
    }

    /// The kit's commands as the code before factorium#306 set them
    /// (`engine=command` each), in place of its one event (a pin's).
    pub fn kit_as_code_before_306_set_it(&self, commands: &[&str]) {
        let quoted = |t: &str| format!("'{}'", t.replace('\'', "''"));
        let pairs: Vec<String> = commands
            .iter()
            .map(|c| c.split_once('=').unwrap())
            .map(|(e, c)| format!("{}, {}", quoted(e), quoted(c)))
            .collect();
        self.migrate(&format!(
            "UPDATE events SET kind = 'CommandsSet', data = json_object('commands', json_object({})) \
             WHERE kind = 'CheckoutPinned'; DELETE FROM snapshots;",
            pairs.join(", ")
        ));
    }

    /// Issues waiting for a human as the code before factorium#95 wrote
    /// them: `parked`, in their events, rows and snapshots, the tracker's
    /// rows kept at the version that code gave them.
    pub fn issues_as_code_before_95_wrote_them(&self) {
        self.migrate(
            r#"
            UPDATE events SET kind = 'IssueParked' WHERE kind = 'IssueWaitingForHuman';
            UPDATE events SET data = json_remove(json_set(data, '$.parked', json(CASE WHEN
                json_extract(data, '$.waiting_for_human') THEN 'true' ELSE 'false' END)), '$.waiting_for_human')
                WHERE kind = 'IssueOpened';
            UPDATE events SET meta = json_set(meta, '$.command', 'issue.park')
                WHERE json_extract(meta, '$.command') = 'issue.wait_for_human';
            UPDATE "rows:tracker:issues" SET row = json_set(row, '$.status', 'parked')
                WHERE json_extract(row, '$.status') = 'waiting_for_human';
            UPDATE snapshots SET state = replace(state, '"waiting_for_human"', '"parked"');
            UPDATE checkpoints SET version = 5 WHERE projection = 'tracker';"#,
        );
    }

    /// How many places still hold a name of the code before factorium#95.
    pub fn names_before_95(&self) -> i64 {
        let count = "SELECT (SELECT count(*) FROM events WHERE kind = 'IssueParked' OR data LIKE '%\"parked\":%' \
                     OR meta LIKE '%issue.park\"%') + (SELECT count(*) FROM \"rows:tracker:issues\" WHERE status = \
                     'parked');";
        self.sql().query_row(count, [], |r| r.get(0)).unwrap()
    }

    /// How many events of `kind` the store holds.
    pub fn recorded(&self, kind: &str) -> i64 {
        self.sql().query_row("SELECT count(*) FROM events WHERE kind = ?1", [kind], |r| r.get(0)).unwrap()
    }

    /// Every row of every table, each table by name: two equal answers mean
    /// nothing was stored between them.
    pub fn stored(&self) -> String {
        let db = self.sql();
        let tables: Vec<String> = db
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let mut all = String::new();
        for table in tables {
            let mut rows = db.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
            let n = rows.column_count();
            let rows = rows.query_map([], |r| {
                (0..n).map(|i| r.get::<_, rusqlite::types::Value>(i)).collect::<Result<Vec<_>, _>>()
            });
            all.push_str(&format!("{table}: {:?}\n", rows.unwrap().map(Result::unwrap).collect::<Vec<_>>()));
        }
        all
    }

    /// An event the tracker cannot read: a checkout added with no data.
    pub fn a_dead_letter_for_the_tracker(&self) {
        let (event, stream) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
        self.sql()
            .execute(
                "INSERT INTO events (id, stream, version, kind, type_version, data, meta) \
                 SELECT ?1, ?2, 1, 'CheckoutAdded', 1, '{}', meta FROM events LIMIT 1",
                [event.to_string(), format!("checkout/{stream}")],
            )
            .unwrap();
    }

    /// A newer binary's CLI call built the tracker: its checkpoint is of a
    /// later version than the code running now.
    pub fn a_newer_binary_built_the_tracker(&self) {
        self.migrate("UPDATE checkpoints SET version = version + 1 WHERE projection = 'tracker';");
    }

    /// The version of the code that built the tracker.
    pub fn tracker_version(&self) -> i64 {
        let of = "SELECT version FROM checkpoints WHERE projection = 'tracker'";
        self.sql().query_row(of, [], |r| r.get(0)).unwrap()
    }

    /// An event older code could not read, as a variant it did not know: a
    /// checkout's idle turned off, written as `IdleTurnedLater`. The tracker
    /// sets it aside as a dead letter (`HeavyHeld`, v0.1.236, read by v0.1.235).
    pub fn a_dead_letter_older_code_left(&self) {
        self.migrate(
            "INSERT INTO events (id, stream, version, kind, type_version, data, meta) \
             SELECT lower(hex(randomblob(16))), stream, MAX(version) + 1, 'IdleTurnedLater', 1, '{\"off\":true}', \
             meta FROM events WHERE stream = (SELECT stream FROM events WHERE kind = 'CheckoutAdded' LIMIT 1);",
        );
    }

    /// The code running now knows the variant [`Self::a_dead_letter_older_code_left`] wrote.
    pub fn its_variant_known_now(&self) {
        self.migrate("UPDATE events SET kind = 'IdleTurned' WHERE kind = 'IdleTurnedLater';");
    }
}
