#!/usr/bin/env python3
"""**What `deploy/mxr-move.sh` does inside a container** (#2041), one
subcommand each: mail's move from mxr 0.6.160 to 0.6.261, its check against
the mail server, and the way back.

The standard library only, run as `python3 -I` with the image's own Python,
so it has the `sqlite3` and `tomllib` the install runs with. Two kinds of
subcommand:
- **in the install's container** (`docker exec`, as its user), on its home:
  mail's reader, the nightly update's holds and records, turns in flight;
- **in a throwaway container** of the same image, with only `<home>/mail/`
  mounted (at /m) and mxr's installs read-only (at /x): the pause, the
  store's backup, mxr run on a copy of it, the mail server asked read-only,
  the comparison, and the swap.

**It says counts, folder names and UIDs**, never a message's sender,
subject or body (#2012's rule), and no address: an account is "account 1",
in the order of its key. The Message-IDs it compares are kept only in files
under `<home>/mail/`, which no turn is granted.
"""
import fcntl
import hashlib
import imaplib
import json
import os
import queue
import re
import shutil
import signal
import sqlite3
import ssl
import stat
import struct
import subprocess
import sys
import threading
import time
import tomllib

# The tool's name in mise, and in `tool-holds.json` and `tool-updates.jsonl`
# (`captools::MXR_SPEC`).
MXR_SPEC = "github:planetaryescape/mxr"
# What turns the night's move off for good (`toolupdate::MXR_FROZE`).
FROZE = "tool-holds.mxr-frozen"
# mxr's `MessageFlags::SENT`, which its `in:sent` reads (0.6.261's
# `query_builder.rs`: `FilterKind::Sent` is the `is_sent` field, indexed
# from this flag).
SENT = 0b1000
# The searches compared before and after, as the step-3 test asked them
# (j2, t12598): every message, the inbox as Gmail's labels are stored, and
# sent mail.
QUERIES = {
    "all": "after:1970-01-01",
    "inbox": r'(in:inbox OR label:"\\Inbox")',
    "sent": r'(in:sent OR label:"\\Sent")',
}
# The store's files that a write changes, and its index.
STORE_FILES = ("mxr.db", "mxr.db-wal", "mxr.db-shm")
CA = "/etc/ssl/certs/ca-certificates.crt"


def say(*a):
    print(*a, flush=True)


def fail(msg, code=1):
    print(f"mxr_move: {msg}", file=sys.stderr, flush=True)
    sys.exit(code)


def norm(h):
    """A Message-ID as compared: no angle brackets or spaces, lower case."""
    return (h or "").strip().strip("<>").strip().lower()


def fsync_dir(d):
    fd = os.open(d, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def write_private(path, data):
    """`data` at `path`, whole or not at all, 0600: a temp file beside it,
    synced, then renamed over it."""
    tmp = f"{path}.tmp-{os.getpid()}"
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "wb") as f:
        f.write(data)
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, path)
    fsync_dir(os.path.dirname(os.path.abspath(path)))


def save_json(path, v):
    write_private(path, json.dumps(v, indent=1, sort_keys=True).encode())


def load_json(path):
    with open(path, "rb") as f:
        return json.loads(f.read())


def sha256_of(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()


# ---------------------------------------------------------------------------
# In the install's container, on its home.


def reader_pids(home):
    """**Mail's reader**: each `mxr daemon --stdio` on `<home>/mail/data`
    (`mail_read::start`), with the binary it runs. Not the send instance,
    which has a store of its own."""
    want = f"MXR_DATA_DIR={os.path.join(home, 'mail', 'data')}".encode()
    found = []
    for d in os.listdir("/proc"):
        if not d.isdigit():
            continue
        try:
            with open(f"/proc/{d}/cmdline", "rb") as f:
                argv = f.read().split(b"\0")
            if len(argv) < 3 or os.path.basename(argv[0]) != b"mxr" or argv[1:3] != [b"daemon", b"--stdio"]:
                continue
            with open(f"/proc/{d}/environ", "rb") as f:
                env = f.read().split(b"\0")
        except OSError:
            continue
        if want in env:
            try:
                exe = os.readlink(f"/proc/{d}/exe")
            except OSError:
                exe = argv[0].decode("utf-8", "replace")
            found.append((int(d), exe))
    return found


def cmd_reader(home, *flags):
    """Mail's reader, as JSON; with `--stop`, stopped as the harness stops it
    (`Daemon::stop`): its group sent SIGTERM, five seconds, then SIGKILL."""
    found = reader_pids(home)
    if "--stop" in flags:
        for pid, _ in found:
            try:
                os.killpg(pid, signal.SIGTERM)
            except OSError:
                try:
                    os.kill(pid, signal.SIGTERM)
                except OSError:
                    pass
        until = time.time() + 5
        while time.time() < until and any(os.path.exists(f"/proc/{p}") for p, _ in found):
            time.sleep(0.1)
        for pid, _ in found:
            if os.path.exists(f"/proc/{pid}"):
                try:
                    os.killpg(pid, signal.SIGKILL)
                except OSError:
                    try:
                        os.kill(pid, signal.SIGKILL)
                    except OSError:
                        pass
    say(json.dumps({"pids": [p for p, _ in found], "exe": [e for _, e in found]}))


def is_mxr_of(exe, version):
    """**Whether `exe`, the file a process runs, is mxr `version`'s** (#2206):
    `<version>/mxr` for a release up to 0.6.261, and in one with a launcher
    (from 0.6.312) `<version>/bin/mxr` or `<version>/bin/mxr-runtime`. The
    launcher starts the runtime in its own place and keeps `bin/mxr` as the
    process's name, so the reader's exe is the runtime. MEASURED 14 Dec on the
    0.6.312 tarball, in a throwaway container of the install's image:
    argv[0] `<version>/bin/mxr`, exe `<version>/bin/mxr-runtime`."""
    d, name = os.path.split(exe)
    if os.path.basename(d) == "bin":
        return name in ("mxr", "mxr-runtime") and os.path.basename(os.path.dirname(d)) == version
    return name == "mxr" and os.path.basename(d) == version


def cmd_reader_runs(home, version):
    """Exit 0 when mail's reader runs mxr `version`, by the file it runs
    ([`is_mxr_of`]): a reader, and every one is that version's."""
    found = reader_pids(home)
    if not found:
        fail("mail's reader isn't running")
    wrong = [e for _, e in found if not is_mxr_of(e, version)]
    if wrong:
        fail(f"mail's reader runs {', '.join(wrong)}, not mxr {version}")
    say("ok")


def binary_in(dirs):
    """**The mxr the harness runs**, in the directories `mise bin-paths`
    names, as `captools::pinned_binary` finds it: the first `mxr` in any of
    them. A release up to 0.6.261 has it in `<version>/`. From 0.6.312 the
    tarball has `bin/mxr`, a launcher, and `bin/mxr-runtime`, which is also
    `<version>/mxr` (a hard link): `mise bin-paths` gives `<version>/bin`, the
    harness runs the launcher, and its label and hash are the launcher's.
    Composing `<version>/mxr` finds the runtime, which isn't it (#2206)."""
    for d in dirs:
        p = os.path.join(d, "mxr")
        if os.path.isfile(p):
            return p
    return None


def cmd_binary(*dirs):
    """The path of the mxr in `mise bin-paths`' directories ([`binary_in`])."""
    p = binary_in(dirs)
    if p is None:
        fail("no mxr in " + (", ".join(dirs) or "any directory"))
    say(p)


def cmd_store_open(home):
    """The processes with the store open, by pid: none while it's paused."""
    data = os.path.realpath(os.path.join(home, "mail", "data"))
    names = {os.path.join(data, n) for n in STORE_FILES}
    pids = set()
    for d in os.listdir("/proc"):
        if not d.isdigit():
            continue
        try:
            fds = os.listdir(f"/proc/{d}/fd")
        except OSError:
            continue
        for fd in fds:
            try:
                if os.readlink(f"/proc/{d}/fd/{fd}") in names:
                    pids.add(int(d))
            except OSError:
                pass
    say(json.dumps(sorted(pids)))


def mxr_hold(home):
    try:
        h = load_json(os.path.join(home, "tool-holds.json"))
    except FileNotFoundError:
        return None
    except ValueError:
        fail("tool-holds.json isn't JSON")
    return h.get(MXR_SPEC) if isinstance(h, dict) else None


def cmd_hold_entry(home):
    """mxr's hold in `tool-holds.json`, as JSON (`null` for none)."""
    say(json.dumps(mxr_hold(home), separators=(",", ":")))


def cmd_precheck_hold(home, version):
    """**mxr held as the move expects**: frozen on `version`, and the freeze
    noted (`tool-holds.mxr-frozen`), as the freeze's boot leaves it
    (`toolupdate::freeze_once`)."""
    e = mxr_hold(home)
    problems = []
    if not os.path.exists(os.path.join(home, FROZE)):
        problems.append(f"the freeze isn't noted (no {FROZE}): has a harness with it booted here?")
    if not e:
        problems.append("tool-holds.json holds no mxr")
    else:
        if e.get("keep") != version:
            problems.append(f"mxr is held on {e.get('keep')}, not {version}")
        if not e.get("frozen"):
            problems.append("mxr's hold isn't frozen")
    for p in problems:
        say(f"not ok: {p}")
    if problems:
        sys.exit(1)
    say(f"ok: mxr is held on {version}, frozen (\"{e['frozen']}\"), and the freeze is noted")


def set_hold(home, entry):
    """**mxr's hold made `entry`**, every other tool's left as it is. The
    file is the harness's (`toolupdate::save_holds`): written whole, 0600.
    One that isn't JSON is refused, never replaced: the harness reads it as
    no holds at all, and the night would move mxr."""
    path = os.path.join(home, "tool-holds.json")
    try:
        h = load_json(path)
    except FileNotFoundError:
        h = {}
    if not isinstance(h, dict):
        fail(f"{path} isn't a map of holds; left as it is")
    if not isinstance(entry.get("keep"), str) or not entry.get("frozen"):
        fail("a hold here keeps a version and is frozen")
    h[MXR_SPEC] = {k: entry[k] for k in ("keep", "failed", "frozen") if entry.get(k) is not None}
    write_private(path, json.dumps(h, separators=(",", ":")).encode())


def cmd_set_hold(home, entry_json):
    set_hold(home, json.loads(entry_json))
    e = mxr_hold(home)
    say(f"mxr held on {e['keep']}, frozen (\"{e['frozen']}\")")


def record(home, kind, frm, to, sha, reason=None, now=None):
    """**A line in the nightly update's record** (`tool-updates.jsonl`), as
    `jsonl::Appender` writes one: under an exclusive flock of the file, the
    next seq, one whole line. `updated` is what makes the harness run `to`
    (`captools::checked_newer` runs a newer mxr only by the sha256 the
    update checked it by); `failed`, checked, is what makes it never run it
    nor try it again."""
    path = os.path.join(home, "tool-updates.jsonl")
    while True:
        fd = os.open(path, os.O_RDWR | os.O_APPEND | os.O_CREAT | os.O_NOFOLLOW, 0o644)
        f = os.fdopen(fd, "a+b")
        fcntl.flock(f.fileno(), fcntl.LOCK_EX)
        try:
            same = os.fstat(f.fileno()).st_ino == os.stat(path).st_ino
        except FileNotFoundError:
            same = False
        if same:
            break
        f.close()
    with f:
        f.seek(0)
        data = f.read()
        last = 0
        for line in data.splitlines():
            try:
                last = max(last, int(json.loads(line).get("seq", 0)))
            except (ValueError, AttributeError, TypeError):
                continue
        rec = {"seq": last + 1, "at": int(now if now is not None else time.time()), "kind": kind,
               "tool": MXR_SPEC, "from": frm, "to": to}
        if kind == "updated":
            rec["sha256"] = sha
        elif kind == "failed":
            rec.update(reason=reason or "", checked=True, sha256=sha)
        else:
            fail(f"no such record: {kind}")
        line = json.dumps(rec, separators=(",", ":")).encode() + b"\n"
        if data and not data.endswith(b"\n"):
            line = b"\n" + line
        f.write(line)
        f.flush()
        os.fsync(f.fileno())
    return rec


def cmd_record(home, kind, frm, to, sha, *reason):
    rec = record(home, kind, frm, to, sha, " ".join(reason) or None)
    say(f"recorded: {rec['kind']} {rec['from']} -> {rec['to']} (seq {rec['seq']})")


def cmd_busy(home):
    """Turns in flight: the markers `deploy/update.sh` counts."""
    try:
        say(len(os.listdir(os.path.join(home, "in-flight"))))
    except FileNotFoundError:
        say(0)


def cmd_opened_by(home):
    """Which mxr the harness last opened the store with
    (`mail_read::mark_opened`: "<version> <sha256>"), and when."""
    p = os.path.join(home, "mail", ".data.vilago-opened-by")
    try:
        st = os.stat(p)
        with open(p) as f:
            say(json.dumps({"said": f.read().strip(), "at": st.st_mtime_ns}))
    except FileNotFoundError:
        say(json.dumps({"said": None, "at": 0}))


def cmd_sha256(path):
    say(sha256_of(path))


# ---------------------------------------------------------------------------
# In a throwaway container: `<home>/mail/` at /m.


def cmd_hold_lease(lease, flag):
    """**The pause** (#2041): mxr's own lease beside the store held
    exclusively, for as long as this runs. It's how mxr keeps its stores
    still for offline maintenance (0.6.160's and 0.6.261's
    `workspace_lease.rs`): every mxr takes it shared before it opens the
    store, with `try_lock_shared`, and one that can't says "Workspace is
    held by offline maintenance" and ends, the store untouched. So the
    harness's next start of the reader is refused, and nothing opens the
    store, till this ends. Waits for the reader's own hold to go first.
    `flag` is written once it's held.

    **Ended by TERM or INT, whenever it comes** (j2, #2150's gate). A
    handler and `signal.pause()` lose a signal that lands after Python last
    looked and before the `pause` syscall: its handler only runs at the
    next look, which never comes, and the lease is held for good. A gate
    run hung 13 minutes on it. So once the lease is held, both are blocked
    and taken with `sigwait`, which returns at once for one already
    pending. The handlers stay for the wait for the reader, when nothing
    is blocked: as PID 1 in its container, this would drop a signal it had
    no handler for."""
    fd = os.open(lease, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    if not stat.S_ISREG(os.fstat(fd).st_mode):
        fail(f"{lease} is not a regular file")
    ends = {signal.SIGTERM, signal.SIGINT}
    for s in ends:
        signal.signal(s, lambda *_: sys.exit(0))
    fcntl.flock(fd, fcntl.LOCK_EX)
    # One that came before this runs its handler here, as Python checks for
    # pending signals once the mask is set.
    signal.pthread_sigmask(signal.SIG_BLOCK, ends)
    write_private(flag, f"{int(time.time())} {os.getpid()}\n".encode())
    signal.sigwait(ends)
    sys.exit(0)


def store_facts(data):
    """**What a write to the store would change**: each file's inode, size
    and time, and the index's files'. The -shm's time is left out: a reader
    marks it."""
    f = {}
    for n in STORE_FILES:
        try:
            s = os.lstat(os.path.join(data, n))
            f[n] = [s.st_ino, s.st_size] + ([] if n.endswith("-shm") else [s.st_mtime_ns])
        except FileNotFoundError:
            f[n] = None
    idx = os.path.join(data, "search_index")
    if os.path.isdir(idx):
        entries = sorted(
            (e.name, e.stat(follow_symlinks=False).st_size, e.stat(follow_symlinks=False).st_mtime_ns)
            for e in os.scandir(idx)
        )
        f["search_index"] = hashlib.sha256(json.dumps(entries).encode()).hexdigest()
    else:
        f["search_index"] = None
    return f


def cmd_facts(data, out_path=None):
    f = store_facts(data)
    if out_path:
        save_json(out_path, f)
    say(json.dumps(f))


def copy_index(src, dst):
    """The index's folder, copied; a link in it is refused, not followed."""
    for e in os.scandir(src):
        if e.is_symlink() or not (e.is_file(follow_symlinks=False) or e.is_dir(follow_symlinks=False)):
            fail(f"{e.path} is not a plain file; not copied")
    shutil.copytree(src, dst, symlinks=True)


def cmd_backup(data, dest):
    """**The store backed up** with SQLite's backup API, from a read-only
    connection (so this writes nothing to it), checked, and its index copied
    beside it. `dest` must not be there yet."""
    os.makedirs(dest, mode=0o700)
    src = sqlite3.connect(f"file:{os.path.join(data, 'mxr.db')}?mode=ro", uri=True)
    dst = sqlite3.connect(os.path.join(dest, "mxr.db"))
    src.backup(dst)
    dst.close()
    src.close()
    c = sqlite3.connect(f"file:{os.path.join(dest, 'mxr.db')}?mode=ro", uri=True)
    ok = c.execute("PRAGMA quick_check").fetchone()[0]
    if ok != "ok":
        fail(f"the backup doesn't check: {ok}")
    facts = {
        "messages": c.execute("SELECT count(*) FROM messages").fetchone()[0],
        "accounts": c.execute("SELECT count(*) FROM accounts").fetchone()[0],
        "schema": c.execute("SELECT max(version) FROM schema_migrations").fetchone()[0],
    }
    c.close()
    if os.path.isdir(os.path.join(data, "search_index")):
        copy_index(os.path.join(data, "search_index"), os.path.join(dest, "search_index"))
    facts["bytes"] = sum(
        os.path.getsize(os.path.join(r, n)) for r, _, ns in os.walk(dest) for n in ns
    )
    facts["sha256"] = sha256_of(os.path.join(dest, "mxr.db"))
    save_json(os.path.join(dest, "backup.json"), facts)
    say(f"backed up: {facts['messages']} messages, {facts['accounts']} account(s), schema "
        f"{facts['schema']}, {facts['bytes'] // (1 << 20)} MiB with the index")


def cmd_copy(backup, config, root, *flags):
    """**A copy to run mxr on**, at `root`: the backup's store, and its index
    unless `--no-index`, under `data/`, and mail's config under `config/`."""
    for d in ("config", "data", "run"):
        os.makedirs(os.path.join(root, d), mode=0o700)
    shutil.copy2(os.path.join(backup, "mxr.db"), os.path.join(root, "data", "mxr.db"))
    if "--no-index" not in flags and os.path.isdir(os.path.join(backup, "search_index")):
        copy_index(os.path.join(backup, "search_index"), os.path.join(root, "data", "search_index"))
    for n in ("config.toml", "secrets.toml"):
        shutil.copy2(os.path.join(config, n), os.path.join(root, "config", n))
        os.chmod(os.path.join(root, "config", n), 0o600)


def cmd_rm(*paths):
    for p in paths:
        if os.path.isdir(p) and not os.path.islink(p):
            shutil.rmtree(p)
        elif os.path.lexists(p):
            os.remove(p)


def config_accounts(root):
    """mail's accounts as its config names them, by key, in key order: each
    one's email and IMAP settings (`mail_read::daemon_config`)."""
    with open(os.path.join(root, "config", "config.toml"), "rb") as f:
        cfg = tomllib.load(f)
    return dict(sorted(cfg.get("accounts", {}).items()))


def secret_for(root, password_ref, username):
    """The password mxr would use: the secret whose service is
    `vread/<password_ref>` (`mail_read::secrets_toml`), for that address."""
    with open(os.path.join(root, "config", "secrets.toml"), "rb") as f:
        sec = tomllib.load(f).get("secret", [])
    for s in sec:
        if s.get("service") in (f"vread/{password_ref}", password_ref) and (
            s.get("account", "").lower() == (username or "").lower()
        ):
            return s["secret"]
    fail(f"no password for {password_ref}")


def imap_login(sync, root):
    m = imaplib.IMAP4_SSL(sync["host"], int(sync.get("port", 993)),
                          ssl_context=ssl.create_default_context(cafile=CA if os.path.exists(CA) else None),
                          timeout=120)
    m.login(sync["username"], secret_for(root, sync["password_ref"], sync["username"]))
    return m


def all_mail_name(m):
    """Gmail's All Mail, by its `\\All` attribute, or None."""
    for line in m.list()[1]:
        line = line.decode("utf-8", "replace") if isinstance(line, bytes) else str(line)
        if "\\All" in line:
            g = re.search(r'"((?:[^"\\]|\\.)*)"\s*$', line) or re.search(r"(\S+)\s*$", line)
            return g.group(1) if g else None
    return None


def examine(m, n, box):
    """`box` examined (read only): how many messages it says it holds."""
    typ, data = m.select(f'"{box}"' if box != "INBOX" else box, readonly=True)
    if typ != "OK":
        fail(f"account {n}: {box} couldn't be examined ({typ})")
    return int(data[0])


def all_uids(m, n, box, said):
    """**Every UID in `box`, or a failure** (j2's review of #2127): `UID
    SEARCH ALL` must say OK and list as many as the folder holds -- what
    EXAMINE said, or a later EXISTS. Gmail's `NO [THROTTLED]` comes back
    from imaplib without raising, and must not read as an empty folder."""
    typ, data = m.uid("SEARCH", None, "ALL")
    if typ != "OK":
        fail(f"account {n}: {box}: UID SEARCH said {typ}")
    uids = [int(x) for x in (data[0] or b"").split()]
    later = m.untagged_responses.get("EXISTS") or [None]
    holds = int(later[-1]) if later[-1] is not None else said
    if len(uids) != holds:
        fail(f"account {n}: {box}: UID SEARCH listed {len(uids)} of the {holds} it holds")
    return uids


def code_value(m, code):
    typ, dat = m.response(code)
    if not dat or dat[0] is None:
        return None
    v = dat[-1]
    v = v.decode() if isinstance(v, bytes) else str(v)
    return int(v.split()[0])


def cmd_uids(root, out_path):
    """**Where each Gmail account's All Mail starts**, read-only (EXAMINE,
    `UID SEARCH ALL`): its lowest UID, its UIDVALIDITY, UIDNEXT and
    HIGHESTMODSEQ. An account with no All Mail -- not Gmail -- is left
    out, and said."""
    res = {}
    pages = 0
    for n, (key, acc) in enumerate(config_accounts(root).items(), 1):
        s = acc.get("sync", {})
        if s.get("type") != "imap":
            say(f"account {n}: not IMAP ({s.get('type')}); its download is left as it is")
            continue
        m = imap_login(s, root)
        name = all_mail_name(m)
        if not name:
            m.logout()
            say(f"account {n}: no All Mail (not Gmail); its download is left as it is")
            continue
        if not name.isascii() or "&" in name or '"' in name:
            m.logout()
            fail(f"account {n}: All Mail's name isn't plain ASCII ({name!r}); its cursor isn't guessed")
        said = examine(m, n, name)
        u = {
            "all_mail": name,
            "uid_validity": code_value(m, "UIDVALIDITY"),
            "uid_next": code_value(m, "UIDNEXT"),
            "highest_modseq": code_value(m, "HIGHESTMODSEQ"),
        }
        uids = all_uids(m, n, name, said)
        m.logout()
        u["uids"] = sorted(uids)
        u["count"] = len(uids)
        u["lowest"] = min(uids) if uids else None
        if u["uid_validity"] is None or u["uid_next"] is None:
            fail(f"account {n}: {name} gave no UIDVALIDITY or UIDNEXT")
        res[key] = u
        p = -(-(u["uid_next"] - u["lowest"]) // PAGE) if u["lowest"] is not None else 0
        pages += p
        say(f"account {n}: {name} has {u['count']} messages, UIDs from {u['lowest']} "
            f"(UIDNEXT {u['uid_next']}): {p} page(s) to download again")
    save_json(out_path, res)
    say(f"so mail would be paused about {round(pages * PAGE_SECONDS / 60 + 2)} minutes "
        f"({PAGE_SECONDS} s a page, as on build's mailbox on 2 Dec, and about 2 minutes for the rest)")


# mxr's re-download takes All Mail 500 UIDs a page (0.6.261's
# `GMAIL_ALL_MAIL_SYNC_PAGE_UID_SPAN`); each took about 16 s on build's
# mailbox (t12617), a Gmail session included.
PAGE = 500
PAGE_SECONDS = 16


def backfill_cursor(old, u):
    """**The cursor that starts a Gmail account's re-download at its first
    message** (mxr 0.6.261's `ImapCursor` v1, as its own
    `new_backfill` makes one): All Mail as it is now, with a backfill from
    its lowest UID to the newest. mxr pages it 500 UIDs at a time; from a
    cleared cursor it would page from UID 1, through every empty window
    below the lowest (t12598: 3.4 hours where this took 4 minutes). The
    capabilities the old cursor noted are kept."""
    mb = {
        "mailbox": u["all_mail"],
        "uid_validity": u["uid_validity"],
        "uid_next": u["uid_next"],
        "highest_modseq": u["highest_modseq"],
    }
    cur = {
        "v": "1",
        "mailboxes": [mb],
        "backfill": {
            "mailbox": dict(mb),
            "next_uid": u["lowest"],
            "end_uid": u["uid_next"] - 1,
            "gmail_all_mail": True,
        },
    }
    try:
        caps = json.loads(old).get("capabilities") if old else None
    except (ValueError, AttributeError):
        caps = None
    if caps is not None:
        cur["capabilities"] = caps
    return cur


def account_row(db, email):
    rows = db.execute("SELECT id, sync_cursor FROM accounts WHERE lower(email) = lower(?)", (email,)).fetchall()
    if len(rows) != 1:
        fail(f"the store has {len(rows)} accounts for one address, not 1")
    return rows[0]


def cmd_set_cursors(root, uids_path):
    uids = load_json(uids_path)
    accounts = config_accounts(root)
    db = sqlite3.connect(os.path.join(root, "data", "mxr.db"), timeout=10)
    with db:
        for n, key in enumerate(accounts, 1):
            u = uids.get(key)
            if not u:
                continue
            if u.get("lowest") is None:
                say(f"account {n}: All Mail is empty; its cursor is left as it is")
                continue
            acct, old = account_row(db, accounts[key]["email"])
            cur = backfill_cursor(old, u)
            db.execute("UPDATE accounts SET sync_cursor = ? WHERE id = ?", (json.dumps(cur), acct))
            say(f"account {n}: re-download set from UID {u['lowest']} to {u['uid_next'] - 1}")
    db.close()


def protocol_of(version):
    """**The IPC protocol an mxr takes** (`mail_read::handshake_for`): 32
    from 0.6.235, 33 from 0.6.252, 34 from 0.6.255; before 0.6.235 none,
    and no `DeclareClient`."""
    v = tuple(int(x) for x in re.findall(r"\d+", version)[:3])
    if v >= (0, 6, 255):
        return 34
    if v >= (0, 6, 252):
        return 33
    if v >= (0, 6, 235):
        return 32
    return None


class Mxr:
    """**`mxr daemon --stdio` on a copy at `root`**, asked as the harness
    asks it (`mail_read::Conn`): 4-byte big-endian length frames of
    `{"id", "source": "cli", "payload"}`, with the environment
    `mail_read::daemon_env` gives it. Its stderr goes to `root/mxr.stderr`."""

    def __init__(self, binary, root):
        run = os.path.join(root, "run")
        cfg = os.path.join(root, "config")
        self.env = {
            "PATH": "/usr/bin:/bin", "HOME": run, "XDG_RUNTIME_DIR": run, "TMPDIR": run,
            "MXR_INSTANCE": "vread", "MXR_KEYCHAIN": "off", "MXR_ACTIVITY": "off",
            "MXR_CONFIG_DIR": cfg, "MXR_DATA_DIR": os.path.join(root, "data"),
            "MXR_SECRETS_PATH": os.path.join(cfg, "secrets.toml"),
            "MXR_SOCKET_PATH": os.path.join(run, "unused.sock"),
            "SSL_CERT_FILE": CA, "RUST_LOG": "info",
        }
        said = subprocess.run([binary, "--version"], env=self.env, capture_output=True, text=True).stdout
        self.version = (re.findall(r"\d+\.\d+\.\d+", said) or ["0"])[0]
        self.p = subprocess.Popen([binary, "daemon", "--stdio"], env=self.env, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=open(os.path.join(root, "mxr.stderr"), "ab"))
        self.next = 1
        self.waiting = {}
        self.lock = threading.Lock()
        threading.Thread(target=self.read, daemon=True).start()
        proto = protocol_of(self.version)
        if proto:
            self.ask({"cmd": "DeclareClient", "kind": "cli", "protocol_version": proto}, within=1800)

    def read(self):
        while True:
            h = self.p.stdout.read(4)
            if len(h) < 4:
                break
            f = json.loads(self.p.stdout.read(struct.unpack(">I", h)[0]))
            pl = f.get("payload", {})
            if pl.get("type") != "Response":
                continue
            q = self.waiting.pop(f.get("id"), None)
            if q:
                q.put(pl)
        with self.lock:
            for q in self.waiting.values():
                q.put({"status": "Ended", "message": "mxr ended"})
            self.waiting.clear()

    def ask(self, payload, within=120):
        with self.lock:
            if self.p.poll() is not None:
                raise RuntimeError("mxr ended")
            i = self.next
            self.next += 1
            q = queue.Queue()
            self.waiting[i] = q
            b = json.dumps({"id": i, "source": "cli", "payload": dict(payload, type="Request")}).encode()
            self.p.stdin.write(struct.pack(">I", len(b)) + b)
            self.p.stdin.flush()
        try:
            a = q.get(timeout=within)
        except queue.Empty:
            raise RuntimeError(f"no answer in {within}s")
        if a.get("status") == "Ended":
            raise RuntimeError("mxr ended")
        if a.get("status") != "Ok":
            raise RuntimeError(str(a.get("message")))
        return a["data"]

    def close(self):
        try:
            self.p.stdin.close()
        except OSError:
            pass
        self.p.terminate()
        try:
            self.p.wait(timeout=20)
        except subprocess.TimeoutExpired:
            self.p.kill()
            self.p.wait()

    def accounts(self):
        """`{key: account_id}`, as the harness maps them."""
        return {a.get("key") or a["account_id"]: a["account_id"]
                for a in self.ask({"cmd": "ListAccounts"})["accounts"]}

    def search(self, acct, q, offset=0, limit=200):
        return self.ask({"cmd": "Search", "query": q, "limit": limit, "offset": offset, "account_id": acct,
                         "mode": None, "sort": None, "explain": False})

    def status(self, acct):
        s = self.ask({"cmd": "GetSyncStatus", "account_id": acct})["sync"]
        return {k: s.get(k) for k in ("current_cursor_summary", "last_success_at", "last_error",
                                       "sync_in_progress", "last_synced_count", "healthy",
                                       "consecutive_failures")}


def open_mxr(binary, root, within=1800):
    m = Mxr(binary, root)
    t = time.time()
    m.ask({"cmd": "Ping"}, within=within)
    return m, time.time() - t


def cmd_list(root, binary, out_path, wait="1800"):
    """**What mxr lists**, per account and per query in [`QUERIES`], as the
    Message-IDs it has for them; each query asked till it answers (an index
    being rebuilt says so), for up to `wait` seconds."""
    m, opened = open_mxr(binary, root)
    say(f"mxr {m.version} opened the copy in {opened:.0f}s")
    keys = m.accounts()
    db = sqlite3.connect(f"file:{os.path.join(root, 'data', 'mxr.db')}?mode=ro", uri=True)
    accounts = config_accounts(root)
    res = {}
    t0 = time.time()
    for n, key in enumerate(accounts, 1):
        if key not in keys:
            m.close()
            fail(f"account {n}: mxr doesn't list it")
        acct = keys[key]
        hdr = dict(db.execute("SELECT id, message_id_header FROM messages WHERE account_id = ?", (acct,)))
        res[key] = {}
        line = []
        for k, q in QUERIES.items():
            ids, off, err = [], 0, ""
            while True:
                try:
                    r = m.search(acct, q, off)
                except RuntimeError as e:
                    err = str(e)
                    if time.time() - t0 > int(wait):
                        m.close()
                        fail(f"account {n}: {k} never answered in {wait}s: {err[:160]}")
                    time.sleep(2)
                    continue
                got = [x["message_id"] for x in r.get("results", [])]
                ids += got
                off += len(got)
                if not got or off >= (r.get("total") or 0):
                    break
            heads = {norm(hdr.get(i)) for i in ids} - {""}
            res[key][k] = sorted(heads)
            res[key][k + "_without_id"] = sum(1 for i in ids if not norm(hdr.get(i)))
            line.append(f"{k} {len(heads)}")
        say(f"account {n}: " + ", ".join(line) + " (messages, by Message-ID)")
    m.close()
    save_json(out_path, res)
    say(f"listed in {time.time() - t0:.0f}s")


def sync_and_wait(m, acct, within=900):
    """One SyncNow, waited for till its attempt is recorded: a success or an
    error newer than the one before (the step-3 test's client). Not till
    `sync_in_progress` goes false: a stdio daemon keeps it true between a
    re-download's pages (t12598's log)."""
    before = m.status(acct)
    t = time.time()
    m.ask({"cmd": "SyncNow", "account_id": acct, "background": True})
    while time.time() - t < within:
        time.sleep(0.5)
        s = m.status(acct)
        moved = (s["last_success_at"] != before["last_success_at"] or s["last_error"] != before["last_error"]
                 or s["consecutive_failures"] != before["consecutive_failures"])
        if moved and s["last_synced_count"] is not None:
            time.sleep(0.5)
            return m.status(acct)
    raise RuntimeError(f"a sync didn't settle in {within}s")


def cmd_sync(root, binary, mode, max_minutes="120"):
    """**mxr syncs the copy**: with `backfill`, each account page by page
    till its re-download is through, then once more for what came meanwhile;
    with `once`, one sync each. Stops at the first account that can't."""
    m, _ = open_mxr(binary, root)
    keys = m.accounts()
    for n, key in enumerate(config_accounts(root), 1):
        acct = keys.get(key)
        if acct is None:
            m.close()
            fail(f"account {n}: mxr doesn't list it")
        t0, pages, errors = time.time(), 0, 0
        while True:
            try:
                s = sync_and_wait(m, acct)
            except RuntimeError as e:
                m.close()
                fail(f"account {n}: {e}")
            pages += 1
            if s["last_error"]:
                # Gmail cuts a session off now and then (t12598: "IMAP
                # session setup timed out after 30s", twice in a row); the
                # next goes on from where it was.
                errors += 1
                say(f"account {n}: sync {pages} failed ({errors} in a row): {s['last_error'][:100]}")
                if errors >= 5:
                    m.close()
                    fail(f"account {n}: five syncs in a row failed")
                time.sleep(10 * errors)
                continue
            errors = 0
            summary = s["current_cursor_summary"] or ""
            if mode != "backfill" or "backfill" not in summary:
                break
            say(f"account {n}: sync {pages}, {time.time() - t0:.0f}s: "
                + " ".join(w for w in summary.split() if w.startswith(("next_uid=", "end_uid="))))
            if time.time() - t0 > int(max_minutes) * 60:
                m.close()
                fail(f"account {n}: still re-downloading after {max_minutes} minutes")
        say(f"account {n}: {'caught up' if mode == 'backfill' else 'synced'} in {pages} sync(s), "
            f"{time.time() - t0:.0f}s")
    m.close()


def stored_uids(db, acct, all_mail):
    """The All Mail UIDs the store has a row for: mxr names each
    `<All Mail>:<uid>` (`[Gmail]/All Mail:472730`)."""
    prefix = all_mail + ":"
    have = set()
    for (p,) in db.execute("SELECT provider_id FROM messages WHERE account_id = ? AND substr(provider_id, 1, ?) = ?",
                           (acct, len(prefix), prefix)):
        if p[len(prefix):].isdigit():
            have.add(int(p[len(prefix):]))
    return have


def cmd_coverage(root, uids_path):
    """**The re-download went through** (j2's review of #2127), not only as
    mxr's cursor says: every All Mail UID the server listed before it is a
    row in the store -- or, asked again read only, is gone from the server."""
    uids = load_json(uids_path)
    accounts = config_accounts(root)
    db = sqlite3.connect(f"file:{os.path.join(root, 'data', 'mxr.db')}?mode=ro", uri=True)
    try:
        coverage(db, root, uids, accounts)
    finally:
        db.close()


def coverage(db, root, uids, accounts):
    for n, key in enumerate(accounts, 1):
        u = uids.get(key)
        if not u or not u.get("uids"):
            continue
        acct, _ = account_row(db, accounts[key]["email"])
        missing = sorted(set(u["uids"]) - stored_uids(db, acct, u["all_mail"]))
        still = []
        if missing:
            m = imap_login(accounts[key]["sync"], root)
            examine(m, n, u["all_mail"])
            for i in range(0, len(missing), 500):
                typ, data = m.uid("SEARCH", None, "UID " + ",".join(str(x) for x in missing[i:i + 500]))
                if typ != "OK":
                    fail(f"account {n}: {u['all_mail']}: UID SEARCH said {typ}")
                still += (data[0] or b"").split()
            m.logout()
        if still:
            fail(f"account {n}: {len(still)} of All Mail's {len(u['uids'])} messages weren't downloaded again")
        say(f"account {n}: all {len(u['uids'])} of All Mail's messages are in the store again"
            + (f" ({len(missing)} since gone from the server)" if missing else ""))


def cmd_gmail(root, out_path):
    """**The mail server's own inbox**, read-only (EXAMINE, headers fetched
    with BODY.PEEK): the Message-IDs in each account's INBOX."""
    res = {}
    for n, (key, acc) in enumerate(config_accounts(root).items(), 1):
        s = acc.get("sync", {})
        if s.get("type") != "imap":
            continue
        m = imap_login(s, root)
        uids = [str(u) for u in all_uids(m, n, "INBOX", examine(m, n, "INBOX"))]
        ids, without = [], 0
        for i in range(0, len(uids), 300):
            typ, data = m.uid("FETCH", ",".join(uids[i:i + 300]),
                              "(BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])")
            if typ != "OK":
                fail(f"account {n}: INBOX: FETCH said {typ}")
            for part in data:
                if isinstance(part, tuple):
                    g = re.search(r"<([^>]+)>", part[1].decode("utf-8", "replace"))
                    if g:
                        ids.append(norm(g.group(1)))
                    else:
                        without += 1
        m.logout()
        # Every message read, or none of it counts (j2's review of #2127).
        if len(ids) + without != len(uids):
            fail(f"account {n}: INBOX: {len(ids) + without} of its {len(uids)} messages were read")
        res[key] = {"inbox": sorted(set(ids)), "inbox_without_id": without}
        say(f"account {n}: the server's INBOX has {len(uids)} messages ({without} without a Message-ID)")
    save_json(out_path, res)


def put_sent(db, before, accounts):
    """**Sent marks put back** (#2041, Yuki's pick on t12615): each message
    0.6.160 listed as sent, by Message-ID, that has lost it -- mail older
    than what Gmail shows over IMAP, whose mark lived only in 0.6.160's
    index -- gets mxr's SENT flag (what `in:sent` reads) and the account's
    SENT label, as mxr gives sent mail itself. Returns per account the
    noted, and the marked again."""
    done = {}
    for key, b in before.items():
        if key not in accounts:
            continue
        acct, _ = account_row(db, accounts[key]["email"])
        noted = set(b.get("sent", []))
        label = db.execute("SELECT id FROM labels WHERE account_id = ? AND provider_id = 'SENT'",
                           (acct,)).fetchone()
        mark = [i for i, h, f in db.execute(
            "SELECT id, message_id_header, flags FROM messages WHERE account_id = ?", (acct,))
            if norm(h) in noted and not (f or 0) & SENT]
        for i in mark:
            db.execute("UPDATE messages SET flags = flags | ? WHERE id = ?", (SENT, i))
            if label:
                db.execute("INSERT OR IGNORE INTO message_labels (message_id, label_id) VALUES (?, ?)",
                           (i, label[0]))
        done[key] = (len(noted), len(mark), bool(label))
    return done


def cmd_put_sent(root, before_path):
    before = load_json(before_path)
    accounts = config_accounts(root)
    db = sqlite3.connect(os.path.join(root, "data", "mxr.db"), timeout=10)
    with db:
        done = put_sent(db, before, accounts)
    db.close()
    for n, key in enumerate(accounts, 1):
        if key in done:
            noted, marked, label = done[key]
            say(f"account {n}: {noted} listed as sent before; {marked} marked sent again"
                + ("" if label else " (no SENT label in the store, so the flag only)"))


def judge(before, after, server, carry_sent):
    """**Whether the move kept the mail** (#2041, step 8): per account, every
    Message-ID in the server's INBOX is listed by mxr's inbox search; every
    message mxr listed before, it still lists; and, with the sent marks
    carried, every message listed as sent before still is. The lines say
    counts."""
    ok, lines = True, []
    for n, key in enumerate(sorted(before), 1):
        b, a = before[key], after.get(key)
        if a is None:
            ok = False
            lines.append(f"account {n}: MISSING after the move")
            continue
        g = server.get(key)
        parts = []
        if g is not None:
            miss = len(set(g["inbox"]) - set(a["inbox"]))
            parts.append(f"server inbox {len(g['inbox'])}, of them not listed {miss}"
                         + (f" ({g['inbox_without_id']} without a Message-ID not compared)"
                            if g.get("inbox_without_id") else ""))
            if miss:
                ok = False
        else:
            parts.append("server inbox not compared (not IMAP)")
        # By Message-ID, not by count: new mail can hide a lost one in a count.
        gone = len(set(b["all"]) - set(a["all"]))
        parts.append(f"all {len(b['all'])} -> {len(a['all'])}, lost {gone}")
        if gone:
            ok = False
        lost = len(set(b["sent"]) - set(a["sent"]))
        parts.append(f"sent {len(b['sent'])} -> {len(a['sent'])}, lost {lost}")
        if carry_sent and lost:
            ok = False
        parts.append(f"inbox {len(b['inbox'])} -> {len(a['inbox'])}")
        lines.append(f"account {n}: " + "; ".join(parts))
    return ok, lines


def cmd_judge(before_path, after_path, server_path, carry):
    ok, lines = judge(load_json(before_path), load_json(after_path), load_json(server_path), carry == "carry")
    for l in lines:
        say(l)
    say("the move kept the mail" if ok else "the move did NOT keep the mail")
    sys.exit(0 if ok else 1)


def cmd_finalize(root):
    """The copy's store made whole in one file -- its WAL checkpointed in --
    and checked, so it can be moved into place."""
    p = os.path.join(root, "data", "mxr.db")
    db = sqlite3.connect(p, timeout=30)
    busy = db.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()[0]
    ok = db.execute("PRAGMA quick_check").fetchone()[0]
    db.close()
    if busy or ok != "ok":
        fail(f"the copy's store couldn't be made whole: checkpoint busy {busy}, check {ok}")
    for n in ("mxr.db-wal", "mxr.db-shm"):
        q = os.path.join(root, "data", n)
        if os.path.exists(q) and os.path.getsize(q) and n.endswith("-wal"):
            fail("the copy's WAL is still there after its checkpoint")
    say("the copy's store is whole and checks")


def same_facts(was, now):
    return json.dumps(was, sort_keys=True) == json.dumps(now, sort_keys=True)


def move_aside(data, to, moved):
    """The store's files and index moved from `data` to `to`, all renames
    (one file system), each noted in `moved` as it goes, so a failure part
    way can put them back ([`put_back`])."""
    os.makedirs(to, mode=0o700)
    for n in STORE_FILES + ("search_index",):
        src = os.path.join(data, n)
        if os.path.lexists(src):
            os.rename(src, os.path.join(to, n))
            moved.append(n)
    fsync_dir(data)
    fsync_dir(to)


def put_back(data, to, moved, placed):
    """Undo [`move_aside`] and what was placed after it: each of `placed`
    (in `data`) back to where it came from, then `moved` back from `to`."""
    for n, src in reversed(placed):
        if os.path.lexists(os.path.join(data, n)):
            os.rename(os.path.join(data, n), src)
    for n in reversed(moved):
        os.rename(os.path.join(to, n), os.path.join(data, n))
    fsync_dir(data)


def cmd_swap(data, work, keep, facts_path):
    """**The checked copy put in place** of the paused store. Refused if the
    store changed since it was backed up -- something wrote it, or took it
    away -- so nothing written meanwhile is lost. The store it replaces is
    kept, moved, at `keep`."""
    if not same_facts(load_json(facts_path), store_facts(data)):
        fail("the store changed while mail was paused; the copy is NOT put in place")
    for n in ("mxr.db",):
        if not os.path.isfile(os.path.join(work, n)):
            fail(f"the copy has no {n}")
    moved, placed = [], []
    try:
        move_aside(data, keep, moved)
        for n in ("mxr.db", "search_index"):
            if os.path.lexists(os.path.join(work, n)):
                os.rename(os.path.join(work, n), os.path.join(data, n))
                placed.append((n, os.path.join(work, n)))
        fsync_dir(data)
    except OSError as e:
        put_back(data, keep, moved, placed)
        fail(f"the copy couldn't be put in place ({e}); the store is as it was")
    say("the checked copy is in place; the store it replaced is kept beside the backup")


def cmd_restore(data, backup, keep):
    """**The backup put back** (`--rollback`): the backup and its index
    copied into `data` under temp names, then the store there now moved
    aside to `keep`, then the copies renamed into place -- copied, so the
    backup stays for another go. `restored` is written beside `keep` once
    it's done."""
    if not os.path.isfile(os.path.join(backup, "mxr.db")):
        fail(f"no backup at {backup}")
    want = load_json(os.path.join(backup, "backup.json")).get("sha256")
    if want and sha256_of(os.path.join(backup, "mxr.db")) != want:
        fail("the backup isn't the one taken: its sha256 changed")
    # **Copied in first, under temp names** (j2's review of #2127): a copy
    # that fails leaves the store where it was, never a folder with no
    # store, where the next reader would make an empty one.
    tmp = {"mxr.db": os.path.join(data, f".mxr.db.restoring-{os.getpid()}")}
    try:
        shutil.copy2(os.path.join(backup, "mxr.db"), tmp["mxr.db"])
        with open(tmp["mxr.db"], "rb") as f:
            os.fsync(f.fileno())
        if os.path.isdir(os.path.join(backup, "search_index")):
            tmp["search_index"] = os.path.join(data, f".search_index.restoring-{os.getpid()}")
            copy_index(os.path.join(backup, "search_index"), tmp["search_index"])
    except (OSError, SystemExit) as e:
        cmd_rm(*tmp.values())
        fail(f"the backup couldn't be copied in ({e}); the store is as it was")
    moved, placed = [], []
    try:
        move_aside(data, keep, moved)
        for n, t in tmp.items():
            os.rename(t, os.path.join(data, n))
            placed.append((n, t))
        fsync_dir(data)
    except OSError as e:
        put_back(data, keep, moved, placed)
        cmd_rm(*tmp.values())
        fail(f"the backup couldn't be put in place ({e}); the store is as it was")
    write_private(os.path.join(os.path.dirname(os.path.abspath(keep)), "restored"),
                  f"{int(time.time())} {os.path.basename(keep)}\n".encode())
    say("the backup is back in place; the store it replaced is kept beside it")


def cmd_state(path, *pairs):
    """The move's own record, `move.json`: each `key=value` set (a value that
    reads as JSON is kept as such); printed whole."""
    try:
        st = load_json(path)
    except FileNotFoundError:
        st = {}
    os.makedirs(os.path.dirname(path), mode=0o700, exist_ok=True)
    for p in pairs:
        k, _, v = p.partition("=")
        try:
            st[k] = json.loads(v)
        except ValueError:
            st[k] = v
    if pairs:
        save_json(path, st)
    say(json.dumps(st, sort_keys=True))


def cmd_get(path, key):
    try:
        v = load_json(path).get(key)
    except FileNotFoundError:
        v = None
    say("" if v is None else (v if isinstance(v, str) else json.dumps(v)))


def cmd_exists(path):
    """Whether `path` is there; a `*` in it matches as the shell would."""
    import glob
    sys.exit(0 if (glob.glob(path) if "*" in path else os.path.exists(path)) else 1)


def cmd_updating(home):
    """**New turns held while the move waits for the restart** (#1637's
    marker, as base's deploy writes it): `since <unix>` in the home. The
    harness starts no new turn while it's there, and removes it at boot."""
    write_private(os.path.join(home, "updating"), f"since {int(time.time())}\n".encode())


COMMANDS = {
    # In the install's container.
    "reader": cmd_reader,
    "reader-runs": cmd_reader_runs,
    "binary": cmd_binary,
    "store-open": cmd_store_open,
    "hold-entry": cmd_hold_entry,
    "precheck-hold": cmd_precheck_hold,
    "set-hold": cmd_set_hold,
    "record": cmd_record,
    "busy": cmd_busy,
    "opened-by": cmd_opened_by,
    "sha256": cmd_sha256,
    "updating": cmd_updating,
    # In a throwaway container.
    "hold-lease": cmd_hold_lease,
    "facts": cmd_facts,
    "backup": cmd_backup,
    "copy": cmd_copy,
    "rm": cmd_rm,
    "uids": cmd_uids,
    "set-cursors": cmd_set_cursors,
    "coverage": cmd_coverage,
    "list": cmd_list,
    "sync": cmd_sync,
    "gmail": cmd_gmail,
    "put-sent": cmd_put_sent,
    "judge": cmd_judge,
    "finalize": cmd_finalize,
    "swap": cmd_swap,
    "restore": cmd_restore,
    # Either.
    "state": cmd_state,
    "get": cmd_get,
    "exists": cmd_exists,
}


def main(argv):
    os.umask(0o077)
    if len(argv) < 2 or argv[1] not in COMMANDS:
        fail("usage: mxr_move.py <" + "|".join(COMMANDS) + "> ...", 2)
    try:
        COMMANDS[argv[1]](*argv[2:])
    except TypeError as e:
        if "positional argument" in str(e):
            fail(f"{argv[1]}: {e}", 2)
        raise


if __name__ == "__main__":
    main(sys.argv)
