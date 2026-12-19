#!/usr/bin/env python3
"""**`deploy/mxr_move.py`'s own tests** (#2041), on made-up stores and files
in a temp folder: no mxr, no network, no mail. Run by
`crates/vilago/tests/mxr_move.rs`, so the gate runs them:

    python3 -I deploy/mxr_move_test.py
"""
import fcntl
import json
import os
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import mxr_move as mm  # noqa: E402

HELPER = os.path.join(os.path.dirname(os.path.abspath(__file__)), "mxr_move.py")


def made_up_store(path):
    """The tables the helper touches, as mxr's schema has them (made-up
    rows): two accounts, a SENT label for the first only."""
    db = sqlite3.connect(path)
    db.executescript("""
        CREATE TABLE accounts (id TEXT PRIMARY KEY, email TEXT, sync_cursor TEXT);
        CREATE TABLE messages (id TEXT PRIMARY KEY, account_id TEXT, message_id_header TEXT, flags INTEGER);
        CREATE TABLE labels (id TEXT PRIMARY KEY, account_id TEXT, provider_id TEXT, UNIQUE (account_id, provider_id));
        CREATE TABLE message_labels (message_id TEXT, label_id TEXT, PRIMARY KEY (message_id, label_id));
        CREATE TABLE schema_migrations (version INTEGER);
        INSERT INTO schema_migrations VALUES (97);
        INSERT INTO accounts VALUES ('a1', 'one@example.com', NULL), ('a2', 'Two@example.com', NULL);
        INSERT INTO labels VALUES ('l-sent', 'a1', 'SENT'), ('l-inbox', 'a1', 'INBOX');
        INSERT INTO messages VALUES
          ('m1', 'a1', '<Old-Sent@example.com>', 0),
          ('m2', 'a1', '<old-sent@example.com>', 1),
          ('m3', 'a1', '<kept@example.com>', 8),
          ('m4', 'a1', '<not-sent@example.com>', 0),
          ('m5', 'a2', '<old-sent@example.com>', 0),
          ('m6', 'a2', '<two-sent@example.com>', 0);
    """)
    db.commit()
    return db


def accounts():
    return {"k1": {"email": "one@example.com"}, "k2": {"email": "two@example.com"}}


class Cursor(unittest.TestCase):
    def test_the_redownload_starts_at_the_lowest_uid_as_mxr_writes_one(self):
        old = json.dumps({"v": "1", "mailboxes": [{"mailbox": "[Gmail]/All Mail", "uid_validity": 1,
                                                    "uid_next": 400, "highest_modseq": 9}],
                          "capabilities": {"condstore": True, "x_gm_ext_1": True}, "backfill": None})
        u = {"all_mail": "[Gmail]/All Mail", "uid_validity": 1, "uid_next": 472500, "highest_modseq": 77,
             "lowest": 471001}
        c = mm.backfill_cursor(old, u)
        mb = {"mailbox": "[Gmail]/All Mail", "uid_validity": 1, "uid_next": 472500, "highest_modseq": 77}
        # The shape of 0.6.261's own `new_backfill` (its cursor.rs test).
        self.assertEqual(c, {"v": "1", "mailboxes": [mb],
                             "capabilities": {"condstore": True, "x_gm_ext_1": True},
                             "backfill": {"mailbox": mb, "next_uid": 471001, "end_uid": 472499,
                                          "gmail_all_mail": True}})
        self.assertNotIn("capabilities", mm.backfill_cursor(None, u))
        self.assertNotIn("capabilities", mm.backfill_cursor("not json", u))


class SentMarks(unittest.TestCase):
    def test_lost_marks_come_back_in_their_own_account_only(self):
        with tempfile.TemporaryDirectory() as d:
            db = made_up_store(os.path.join(d, "mxr.db"))
            before = {"k1": {"sent": ["old-sent@example.com", "kept@example.com"]},
                      "k2": {"sent": ["two-sent@example.com"]}}
            with db:
                done = mm.put_sent(db, before, accounts())
            self.assertEqual(done, {"k1": (2, 2, True), "k2": (1, 1, False)})
            flags = dict(db.execute("SELECT id, flags FROM messages"))
            self.assertEqual(flags, {"m1": 8, "m2": 9, "m3": 8, "m4": 0, "m5": 0, "m6": 8})
            self.assertEqual(sorted(db.execute("SELECT * FROM message_labels")),
                             [("m1", "l-sent"), ("m2", "l-sent")])
            with db:
                again = mm.put_sent(db, before, accounts())
            self.assertEqual(again, {"k1": (2, 0, True), "k2": (1, 0, False)}, "twice is once")
            db.close()


class Judge(unittest.TestCase):
    def lists(self, **over):
        b = {"k1": {"all": ["a", "b", "c", "s"], "inbox": ["a", "b", "x"], "sent": ["s"]}}
        a = {"k1": {"all": ["a", "b", "c", "s", "d"], "inbox": ["a", "b", "d"], "sent": ["s"]}}
        g = {"k1": {"inbox": ["a", "b", "d"], "inbox_without_id": 1}}
        for k, v in over.items():
            {"b": b, "a": a, "g": g}[k[0]]["k1"][k[2:]] = v
        return b, a, g

    def test_every_server_inbox_message_listed_and_none_fewer_keeps_it(self):
        ok, lines = mm.judge(*self.lists(), True)
        self.assertTrue(ok, lines)
        self.assertIn("of them not listed 0", lines[0])
        self.assertNotIn("@", "".join(lines), "no Message-ID or address is said")

    def test_a_server_inbox_message_not_listed_is_a_miss(self):
        ok, _ = mm.judge(*self.lists(g_inbox=["a", "b", "d", "e"]), True)
        self.assertFalse(ok)

    def test_fewer_messages_is_a_miss(self):
        ok, _ = mm.judge(*self.lists(a_all=["a", "b", "c"]), True)
        self.assertFalse(ok)

    def test_a_lost_message_hidden_by_new_mail_is_a_miss(self):
        ok, lines = mm.judge(*self.lists(a_all=["a", "b", "s", "d", "e"]), True)
        self.assertFalse(ok, "as many as before, but c is gone")
        self.assertIn("lost 1", lines[0])

    def test_a_lost_sent_mark_is_a_miss_only_when_they_are_carried(self):
        self.assertFalse(mm.judge(*self.lists(a_sent=[]), True)[0])
        self.assertTrue(mm.judge(*self.lists(a_sent=[]), False)[0])

    def test_an_account_gone_after_is_a_miss(self):
        b, _, g = self.lists()
        self.assertFalse(mm.judge(b, {}, g, True)[0])


class FakeImap:
    """A mail server's answers, as imaplib gives them, for `all_uids`,
    `cmd_gmail` and `cmd_coverage`."""

    def __init__(self, uids, search="OK", fetch="OK", unread=(), gone=()):
        self.uids, self.search, self.fetch, self.unread, self.gone = uids, search, fetch, set(unread), set(gone)
        self.untagged_responses = {}

    def select(self, box, readonly=False):
        self.untagged_responses = {"EXISTS": [str(len(self.uids)).encode()]}
        return "OK", [str(len(self.uids)).encode()]

    def uid(self, cmd, *a):
        if cmd == "SEARCH" and a[1] == "ALL":
            # Gmail, throttling: NO, and nothing listed.
            return (self.search, [b" ".join(str(u).encode() for u in self.uids)] if self.search == "OK" else [None])
        if cmd == "SEARCH":
            asked = {int(x) for x in a[1][4:].split(",")}
            return "OK", [b" ".join(str(u).encode() for u in sorted(asked - self.gone))]
        if self.fetch != "OK":
            return self.fetch, [None]
        out = []
        for u in a[0].split(","):
            if int(u) not in self.unread:
                out += [(f"{u} (UID {u} BODY[...]".encode(), f"Message-ID: <m{u}@example.com>\r\n".encode()), b")"]
        return "OK", out

    def logout(self):
        pass


class ServerReads(unittest.TestCase):
    """**A server that says NO is not an empty folder** (j2's review of
    #2127): every read checked, so step 8 can't pass with nothing read."""

    def setUp(self):
        self.t = tempfile.TemporaryDirectory()
        self.root = self.t.name
        os.makedirs(os.path.join(self.root, "config"))
        os.makedirs(os.path.join(self.root, "data"))
        open(os.path.join(self.root, "config", "config.toml"), "w").write(
            '[accounts.k1]\nemail = "one@example.com"\n[accounts.k1.sync]\ntype = "imap"\n'
            'host = "imap.example.com"\nusername = "one@example.com"\npassword_ref = "r1"\n')
        self.real = mm.imap_login

    def tearDown(self):
        mm.imap_login = self.real
        self.t.cleanup()

    def gmail(self, server):
        mm.imap_login = lambda s, root: server
        out = os.path.join(self.root, "server.json")
        mm.cmd_gmail(self.root, out)
        return json.load(open(out))

    def test_every_inbox_message_read(self):
        self.assertEqual(self.gmail(FakeImap([5, 6]))["k1"],
                         {"inbox": ["m5@example.com", "m6@example.com"], "inbox_without_id": 0})

    def test_a_throttled_search_fails(self):
        with self.assertRaises(SystemExit):
            self.gmail(FakeImap([5, 6], search="NO"))

    def test_a_refused_fetch_fails(self):
        with self.assertRaises(SystemExit):
            self.gmail(FakeImap([5, 6], fetch="NO"))

    def test_a_message_not_read_fails(self):
        with self.assertRaises(SystemExit):
            self.gmail(FakeImap([5, 6], unread=[6]))

    def test_all_mail_listed_short_of_what_it_holds_fails(self):
        m = FakeImap([1, 2, 3])
        m.select('"[Gmail]/All Mail"')
        m.untagged_responses["EXISTS"].append(b"4")
        with self.assertRaises(SystemExit):
            mm.all_uids(m, 1, "[Gmail]/All Mail", 3)

    def coverage(self, server, stored):
        db = sqlite3.connect(os.path.join(self.root, "data", "mxr.db"))
        db.executescript("""
            CREATE TABLE accounts (id TEXT PRIMARY KEY, email TEXT, sync_cursor TEXT);
            CREATE TABLE messages (id TEXT PRIMARY KEY, account_id TEXT, provider_id TEXT);
            INSERT INTO accounts VALUES ('a1', 'one@example.com', NULL);""")
        for u in stored:
            db.execute("INSERT INTO messages VALUES (?, 'a1', ?)", (f"m{u}", u))
        db.commit()
        db.close()
        mm.save_json(os.path.join(self.root, "uids.json"),
                     {"k1": {"all_mail": "[Gmail]/All Mail", "uids": [1, 2, 3, 4]}})
        mm.imap_login = lambda s, root: server
        mm.cmd_coverage(self.root, os.path.join(self.root, "uids.json"))

    def test_a_uid_not_downloaded_again_fails(self):
        with self.assertRaises(SystemExit):
            # An INBOX-folder row doesn't stand for an All Mail one.
            self.coverage(FakeImap([1, 2, 3, 4]),
                          ["[Gmail]/All Mail:1", "[Gmail]/All Mail:2", "[Gmail]/All Mail:3", "INBOX:4"])

    def test_a_uid_gone_from_the_server_meanwhile_is_fine(self):
        self.coverage(FakeImap([1, 2, 3], gone=[4]),
                      ["[Gmail]/All Mail:1", "[Gmail]/All Mail:2", "[Gmail]/All Mail:3"])


class HoldsAndRecords(unittest.TestCase):
    def test_the_hold_is_mxrs_only_and_whole(self):
        with tempfile.TemporaryDirectory() as home:
            p = os.path.join(home, "tool-holds.json")
            with open(p, "w") as f:
                f.write('{"codex": {"keep": "0.164.0", "failed": "0.165.0"}, '
                        '"github:planetaryescape/mxr": {"keep": "0.6.160", "frozen": "#2041: planned"}}')
            mm.set_hold(home, {"keep": "0.6.261", "frozen": "#2041: watching a day after the move"})
            h = json.load(open(p))
            self.assertEqual(h["codex"], {"keep": "0.164.0", "failed": "0.165.0"})
            self.assertEqual(h[mm.MXR_SPEC], {"keep": "0.6.261", "frozen": "#2041: watching a day after the move"})
            self.assertEqual(os.stat(p).st_mode & 0o777, 0o600)

    def test_a_holds_file_that_isnt_a_map_is_left_alone(self):
        with tempfile.TemporaryDirectory() as home:
            p = os.path.join(home, "tool-holds.json")
            open(p, "w").write("[1]")
            with self.assertRaises(SystemExit):
                mm.set_hold(home, {"keep": "0.6.261", "frozen": "x"})
            self.assertEqual(open(p).read(), "[1]")
            with self.assertRaises(SystemExit):
                mm.set_hold(home, {"keep": "0.6.261"})

    def test_records_carry_the_next_seq_on_a_line_of_their_own(self):
        with tempfile.TemporaryDirectory() as home:
            p = os.path.join(home, "tool-updates.jsonl")
            # A whole last line with no newline after it; a torn one would be skipped,
            # as `jsonl.rs` skips a line that doesn't parse.
            open(p, "w").write('{"seq":7,"at":1,"kind":"ran","night":"2026-12-01"}\n'
                               '{"seq":8,"at":2,"kind":"ran","night":"2026-12-02"}')
            r = mm.record(home, "updated", "0.6.160", "0.6.261", "ab" * 32, now=5)
            self.assertEqual(r["seq"], 9)
            f = mm.record(home, "failed", "0.6.160", "0.6.261", "ab" * 32, "#2041: rolled back", now=6)
            lines = open(p).read().split("\n")
            self.assertEqual(json.loads(lines[2]), {"seq": 9, "at": 5, "kind": "updated", "tool": mm.MXR_SPEC,
                                                    "from": "0.6.160", "to": "0.6.261", "sha256": "ab" * 32})
            self.assertEqual(json.loads(lines[3])["seq"], 10)
            self.assertEqual(f["checked"], True)
            self.assertEqual(f["reason"], "#2041: rolled back")
            self.assertEqual(lines[-1], "", "the file ends with a newline")


def hold_lease(lease, flag):
    """The pause, its output to /dev/null: a helper that outlived its test
    mustn't hold the test runner's pipes open (j2, #2150's gate)."""
    return subprocess.Popen([sys.executable, "-I", HELPER, "hold-lease", lease, flag],
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def ended(p, within=10):
    """`p`'s exit code once it's ended, or None, with it killed, if it
    hadn't by then."""
    try:
        return p.wait(within)
    except subprocess.TimeoutExpired:
        p.kill()
        p.wait()
        return None


class Pause(unittest.TestCase):
    def test_the_lease_held_refuses_mxr_and_waits_for_the_reader(self):
        with tempfile.TemporaryDirectory() as d:
            lease = os.path.join(d, ".data.mxr-workspace.lock")
            flag = os.path.join(d, "paused")
            # The reader, holding its lease shared, as mxr does.
            reader = os.open(lease, os.O_RDWR | os.O_CREAT, 0o600)
            fcntl.flock(reader, fcntl.LOCK_SH)
            p = hold_lease(lease, flag)
            try:
                time.sleep(1)
                self.assertFalse(os.path.exists(flag), "it waits while the reader holds the lease")
                os.close(reader)
                for _ in range(100):
                    if os.path.exists(flag):
                        break
                    time.sleep(0.05)
                self.assertTrue(os.path.exists(flag), "it took the lease once the reader let go")
                # A new mxr: `try_lock_shared`, refused.
                again = os.open(lease, os.O_RDWR)
                with self.assertRaises(BlockingIOError):
                    fcntl.flock(again, fcntl.LOCK_SH | fcntl.LOCK_NB)
                os.close(again)
            finally:
                p.terminate()
                code = ended(p)
            self.assertEqual(code, 0, "TERM ends it")
            again = os.open(lease, os.O_RDWR)
            fcntl.flock(again, fcntl.LOCK_SH | fcntl.LOCK_NB)
            os.close(again)

    def test_term_the_moment_it_holds_the_lease_ends_it(self):
        """**The race #2150's gate hung on**: TERM sent as soon as the flag
        is there, before the wait has started. Many times, since the window
        is narrow."""
        with tempfile.TemporaryDirectory() as d:
            lease = os.path.join(d, ".data.mxr-workspace.lock")
            for n in range(40):
                flag = os.path.join(d, f"paused-{n}")
                p = hold_lease(lease, flag)
                try:
                    # Up to 10 s: a new python3 -I under the gate's load (j2).
                    for _ in range(2000):
                        if os.path.exists(flag):
                            break
                        time.sleep(0.005)
                    self.assertTrue(os.path.exists(flag), "it took the free lease")
                finally:
                    p.terminate()
                    code = ended(p)
                self.assertEqual(code, 0, f"round {n}: TERM ends it")

    def test_a_helper_that_won_t_end_is_killed_not_waited_for(self):
        """What hung the gate's runner for 13 minutes: the wait timed out,
        and the helper lived on, holding its pipes."""
        p = subprocess.Popen(["sleep", "60"],
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.assertIsNone(ended(p, within=0.5))
        self.assertEqual(p.returncode, -signal.SIGKILL)

    def test_term_while_it_waits_for_the_reader_ends_it(self):
        """Stopped before it ever holds the lease: it ends, with no flag."""
        with tempfile.TemporaryDirectory() as d:
            lease = os.path.join(d, ".data.mxr-workspace.lock")
            flag = os.path.join(d, "paused")
            reader = os.open(lease, os.O_RDWR | os.O_CREAT, 0o600)
            fcntl.flock(reader, fcntl.LOCK_SH)
            try:
                p = hold_lease(lease, flag)
                try:
                    # Waiting in flock, as /proc/locks lists its blocked
                    # request: TERM before its handler is set would end it
                    # some other way.
                    for _ in range(400):
                        with open("/proc/locks") as f:
                            if any(l.split()[1:2] == ["->"] and f" {p.pid} " in l for l in f):
                                break
                        time.sleep(0.025)
                    else:
                        self.fail("it never waited for the lease")
                finally:
                    p.terminate()
                    code = ended(p)
                self.assertEqual(code, 0, "TERM ends it while it waits")
                self.assertFalse(os.path.exists(flag), "never paused")
            finally:
                os.close(reader)


class Swap(unittest.TestCase):
    def setUp(self):
        self.t = tempfile.TemporaryDirectory()
        d = self.t.name
        self.data, self.work, self.keep = (os.path.join(d, x) for x in ("data", "work", "keep"))
        for x in (self.data, self.work, os.path.join(self.data, "search_index"),
                  os.path.join(self.work, "search_index")):
            os.makedirs(x)
        for x, body in ((self.data, "old"), (self.work, "new")):
            open(os.path.join(x, "mxr.db"), "w").write(body)
            open(os.path.join(x, "search_index", "seg"), "w").write(body)
        open(os.path.join(self.data, "mxr.db-wal"), "w").write("old-wal")
        self.facts = os.path.join(d, "facts.json")
        mm.save_json(self.facts, mm.store_facts(self.data))

    def tearDown(self):
        self.t.cleanup()

    def read(self, *p):
        return open(os.path.join(*p)).read()

    def test_the_copy_goes_in_and_the_store_it_replaces_is_kept(self):
        mm.cmd_swap(self.data, self.work, self.keep, self.facts)
        self.assertEqual(self.read(self.data, "mxr.db"), "new")
        self.assertEqual(self.read(self.data, "search_index", "seg"), "new")
        self.assertFalse(os.path.exists(os.path.join(self.data, "mxr.db-wal")))
        self.assertEqual(self.read(self.keep, "mxr.db"), "old")
        self.assertEqual(self.read(self.keep, "mxr.db-wal"), "old-wal")

    def test_a_swap_that_fails_part_way_is_undone(self):
        real = os.rename
        failed = []

        def failing(src, dst):
            # The new index going in fails, once: the store is moved aside
            # and the new one in by then.
            if dst == os.path.join(self.data, "search_index") and src.startswith(self.work) and not failed:
                failed.append(1)
                raise OSError("made up")
            return real(src, dst)

        mm.os.rename = failing
        try:
            with self.assertRaises(SystemExit):
                mm.cmd_swap(self.data, self.work, self.keep, self.facts)
        finally:
            mm.os.rename = real
        self.assertEqual(self.read(self.data, "mxr.db"), "old")
        self.assertEqual(self.read(self.data, "mxr.db-wal"), "old-wal")
        self.assertEqual(self.read(self.data, "search_index", "seg"), "old")
        self.assertEqual(self.read(self.work, "mxr.db"), "new")
        self.assertEqual(os.listdir(self.keep), [])
        self.assertTrue(failed)

    def test_a_store_written_while_paused_is_not_replaced(self):
        time.sleep(0.01)
        with open(os.path.join(self.data, "mxr.db-wal"), "a") as f:
            f.write("+a write")
        with self.assertRaises(SystemExit):
            mm.cmd_swap(self.data, self.work, self.keep, self.facts)
        self.assertEqual(self.read(self.data, "mxr.db"), "old")
        self.assertFalse(os.path.exists(self.keep))

    def test_the_backup_comes_back_and_stays(self):
        backup = os.path.join(self.t.name, "backup")
        os.makedirs(os.path.join(backup, "search_index"))
        open(os.path.join(backup, "mxr.db"), "w").write("backup")
        open(os.path.join(backup, "search_index", "seg"), "w").write("backup")
        mm.save_json(os.path.join(backup, "backup.json"), {"sha256": mm.sha256_of(os.path.join(backup, "mxr.db"))})
        mm.cmd_restore(self.data, backup, self.keep)
        self.assertEqual(self.read(self.data, "mxr.db"), "backup")
        self.assertEqual(self.read(self.data, "search_index", "seg"), "backup")
        self.assertEqual(self.read(backup, "mxr.db"), "backup", "the backup stays")
        self.assertEqual(self.read(self.keep, "mxr.db"), "old")
        # A copy that fails leaves the store as it was, and no temp behind.
        os.symlink("/etc/hostname", os.path.join(backup, "search_index", "link"))
        with self.assertRaises(SystemExit):
            mm.cmd_restore(self.data, backup, os.path.join(self.t.name, "keep-link"))
        self.assertEqual(self.read(self.data, "mxr.db"), "backup")
        self.assertEqual(sorted(os.listdir(self.data)), ["mxr.db", "search_index"])
        os.remove(os.path.join(backup, "search_index", "link"))
        # One whose bytes changed since it was taken isn't put back.
        open(os.path.join(backup, "mxr.db"), "w").write("changed")
        with self.assertRaises(SystemExit):
            mm.cmd_restore(self.data, backup, os.path.join(self.t.name, "keep2"))
        self.assertEqual(self.read(self.data, "mxr.db"), "backup")


class Protocol(unittest.TestCase):
    def test_the_handshake_follows_the_harness(self):
        self.assertIsNone(mm.protocol_of("0.6.160"))
        self.assertEqual(mm.protocol_of("0.6.235"), 32)
        self.assertEqual(mm.protocol_of("0.6.253"), 33)
        self.assertEqual(mm.protocol_of("0.6.261"), 34)


SCRIPT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "mxr-move.sh")


def put_release(installs, version, launcher):
    """A release as mise unpacks it, under `<installs>/<version>`: up to 0.6.261
    `mxr` in the folder; from 0.6.312 a launcher `bin/mxr` beside
    `bin/mxr-runtime`, which is also `mxr` (a hard link: MEASURED on the
    0.6.312 tarball, #2206). Returns the directory `mise bin-paths` names."""
    d = os.path.join(installs, version)
    os.makedirs(d)
    runtime = os.path.join(d, "mxr")
    with open(runtime, "wb") as f:
        f.write(f"the runtime of {version}".encode())
    os.chmod(runtime, 0o755)
    if not launcher:
        return d
    os.makedirs(os.path.join(d, "bin"))
    os.link(runtime, os.path.join(d, "bin", "mxr-runtime"))
    with open(os.path.join(d, "bin", "mxr"), "wb") as f:
        f.write(f"the launcher of {version}".encode())
    os.chmod(os.path.join(d, "bin", "mxr"), 0o755)
    return os.path.join(d, "bin")


class Binary(unittest.TestCase):
    """**The mxr the harness runs** (#2206), found as `captools::pinned_binary`
    finds it: in the directories `mise bin-paths` names, never by composing
    `<version>/mxr`, which in a release with a launcher is the runtime."""

    def setUp(self):
        self.t = tempfile.TemporaryDirectory()
        self.addCleanup(self.t.cleanup)

    def test_a_release_with_mxr_in_its_folder(self):
        d = put_release(self.t.name, "0.6.261", launcher=False)
        self.assertEqual(mm.binary_in([d]), os.path.join(d, "mxr"))

    def test_a_release_with_a_launcher_is_its_bin_mxr_and_not_the_runtime(self):
        d = put_release(self.t.name, "0.6.312", launcher=True)
        found = mm.binary_in([d])
        self.assertEqual(found, os.path.join(d, "mxr"))
        self.assertTrue(found.endswith("/0.6.312/bin/mxr"), found)
        self.assertEqual(open(found, "rb").read(), b"the launcher of 0.6.312")
        runtime = os.path.join(self.t.name, "0.6.312", "mxr")
        self.assertNotEqual(mm.sha256_of(found), mm.sha256_of(runtime), "not the file `<version>/mxr` is")

    def test_the_first_directory_with_an_mxr_and_none_is_none(self):
        d = put_release(self.t.name, "0.6.261", launcher=False)
        empty = os.path.join(self.t.name, "empty")
        os.makedirs(empty)
        self.assertEqual(mm.binary_in([empty, d]), os.path.join(d, "mxr"))
        self.assertIsNone(mm.binary_in([empty]))
        self.assertIsNone(mm.binary_in([]))
        with self.assertRaises(SystemExit):
            mm.cmd_binary(empty)

    def test_the_helper_says_it_on_its_command_line(self):
        d = put_release(self.t.name, "0.6.312", launcher=True)
        out = subprocess.run([sys.executable, "-I", HELPER, "binary", d], capture_output=True, text=True)
        self.assertEqual((out.returncode, out.stdout.strip()), (0, os.path.join(d, "mxr")), out.stderr)


class ReaderRuns(unittest.TestCase):
    """**Whether mail's reader runs mxr `v`** (#2206): by the file it runs. A
    launcher starts `bin/mxr-runtime` in its own place and keeps `bin/mxr` as
    the name (MEASURED 14 Dec, 0.6.312's tarball, in a throwaway container of
    the install's image: argv[0] `<v>/bin/mxr`, exe `<v>/bin/mxr-runtime`)."""

    def test_either_layout_is_its_version(self):
        for exe, v in [
            ("/h/mxr-installs/0.6.261/mxr", "0.6.261"),
            ("/h/mxr-installs/0.6.312/bin/mxr", "0.6.312"),
            ("/h/mxr-installs/0.6.312/bin/mxr-runtime", "0.6.312"),
        ]:
            self.assertTrue(mm.is_mxr_of(exe, v), (exe, v))

    def test_another_version_or_another_file_is_not(self):
        for exe, v in [
            ("/h/mxr-installs/0.6.261/mxr", "0.6.312"),
            ("/h/mxr-installs/0.6.312/bin/mxr-runtime", "0.6.261"),
            ("/h/mxr-installs/0.6.312/mxr-runtime", "0.6.312"),
            ("/h/mxr-installs/0.6.312/bin/mxr-other", "0.6.312"),
            ("/h/mxr-builds/b1/mxr", "0.6.312"),
            ("/h/mxr-installs/0.6.312/bin/mxr", "bin"),
        ]:
            self.assertFalse(mm.is_mxr_of(exe, v), (exe, v))


def shell_function(name):
    """`name`'s definition in deploy/mxr-move.sh: a one-liner, or from its
    first line to the `}` that starts a line."""
    lines = open(SCRIPT).read().split("\n")
    for i, line in enumerate(lines):
        if line.startswith(name + "() {"):
            if line.rstrip().endswith("}"):
                return line
            for j in range(i + 1, len(lines)):
                if lines[j] == "}":
                    return "\n".join(lines[i : j + 1])
    raise AssertionError(f"mxr-move.sh defines no {name}()")


class Script(unittest.TestCase):
    """**`deploy/mxr-move.sh` finds the binary the harness runs** (#2206), in
    both layouts: its own `mxr_bin` and `xbin`, run with a stand-in `docker`
    that answers `mise bin-paths` from files and runs the real helper."""

    def setUp(self):
        self.t = tempfile.TemporaryDirectory()
        self.addCleanup(self.t.cleanup)
        self.home = os.path.join(self.t.name, "home")
        self.installs = os.path.join(self.home, "mxr-installs")
        os.makedirs(self.installs)
        self.fake = os.path.join(self.t.name, "fake")
        os.makedirs(os.path.join(self.fake, "bin-paths"))
        with open(os.path.join(self.fake, "docker"), "w") as f:
            f.write(
                '#!/bin/sh\n[ "$1" = exec ] || exit 2\nshift\n[ "$1" = -i ] && shift\nshift\n'
                'case "$1" in\n'
                '  mise) [ "$2" = bin-paths ] || exit 2; cat "$FAKE/bin-paths/${3#*@}" 2>/dev/null || exit 1 ;;\n'
                '  python3) exec "$@" ;;\n'
                "  *) exit 2 ;;\nesac\n"
            )
        os.chmod(os.path.join(self.fake, "docker"), 0o755)

    def release(self, version, launcher):
        d = put_release(self.installs, version, launcher)
        with open(os.path.join(self.fake, "bin-paths", version), "w") as f:
            f.write(d + "\n")

    def drive(self, version):
        funcs = "\n".join(shell_function(n) for n in ("hx", "mxr_bin", "xbin"))
        script = (
            "set -uo pipefail\n"
            f"C=vilago SPEC=github:planetaryescape/mxr HELPER={HELPER} HOMEC={self.home} MXR_DIR=mxr-installs\n"
            f"{funcs}\n"
            'b=$(mxr_bin "$1"); echo "bin=$b"; x=$(xbin "$1"); echo "x=$x"; hx sha256 "$b"\n'
        )
        env = dict(os.environ, PATH=self.fake + os.pathsep + os.environ["PATH"], FAKE=self.fake)
        return subprocess.run(["bash", "-c", script, "driver", version], env=env, capture_output=True, text=True)

    def test_a_release_with_mxr_in_its_folder(self):
        self.release("0.6.261", launcher=False)
        out = self.drive("0.6.261")
        self.assertEqual(out.returncode, 0, out.stderr)
        want = os.path.join(self.installs, "0.6.261", "mxr")
        self.assertEqual(
            out.stdout.split("\n")[:3],
            [f"bin={want}", "x=/x/0.6.261/mxr", mm.sha256_of(want)],
        )

    def test_a_release_with_a_launcher_is_watched_as_bin_mxr(self):
        self.release("0.6.312", launcher=True)
        out = self.drive("0.6.312")
        self.assertEqual(out.returncode, 0, out.stderr)
        want = os.path.join(self.installs, "0.6.312", "bin", "mxr")
        self.assertEqual(
            out.stdout.split("\n")[:3],
            [f"bin={want}", "x=/x/0.6.312/bin/mxr", mm.sha256_of(want)],
        )

    def test_a_version_mise_doesnt_have_is_not_found(self):
        self.assertNotEqual(self.drive("0.6.999").returncode, 0)

    def test_no_path_is_composed_from_a_version(self):
        text = open(SCRIPT).read()
        for composed in ("/$FROM/mxr", "/$TO/mxr", "/$v/mxr"):
            self.assertNotIn(composed, text, "the binary is found through mise, as the harness finds it")


if __name__ == "__main__":
    unittest.main(verbosity=1)
