# vilago's service list (#1831)

The services Setup offers, and each one's safety fields, as one signed JSON
document, so a new service is a website change and not a release. #1808's
rule stands: an entry's safety fields come only from a signed catalog. The
code is `vilago_core::ponto::published`; the built-in list is
`ponto/catalog.rs`.

**Live since 21 Nov 2026:** Yuki's public key is pinned (`published::KEYS`).
Every harness fetches the list at boot and once a day, unless its operator
turns that off (`[service_list] fetch = false`). Until vilago.dev serves a
signed list, each fetch fails, logs one line, and is tried again an hour
later, and the built-in list is used. **No test fetches:** `fetch_daily`
does nothing under `cfg(test)`, and the tests drive the fetch with keys and
getters of their own.

## The document

`catalog/v1.json`, served by vilago.dev:

```json
{
  "schema": 3,
  "serial": 7,
  "issued_at": "2026-11-20T23:00:00Z",
  "entries": [ { "description": { "id": "github", ... }, "key_page": "...", ... } ],
  "local": [ { "id": "memory", "name": "Memory", ... } ]
}
```

- **`entries`**: every field of `catalog::Entry`, its `description` as a
  connection's `description.json` has it. **`local`**: every field of
  `catalog::Local`, with `header` as `{name, template}`.
- **Unknown fields are refused**, in the document and in every entry.
  After the first published list, a field added to an entry is a new
  `schema`, so an older build never reads past a safety field it doesn't
  know. **Schema 2** (#1950) adds `money` to an entry: the calls that move
  money, in the words of `always_ask` and apart from it, which no "Always
  allow" covers. **Schema 3** (#1947 PR 2) adds `stores`: the calls that
  store a secret in the service, each a route (a change, one the entry always
  asks about) and where in its JSON body the value goes. A build that reads an
  earlier schema refuses a list with the later field, and one that reads a
  later schema refuses a list at an earlier one, so an older list can't drop
  what a newer build checks. The first
  published list had every field this build
  has, `shareable` (#1830) and `category` (#1829) among them.
- **Read back with the catalog's own checks** (`published::read`): each
  entry's `Description::check`, `DeviceSignIn::check` and `CodeSignIn::check`
  (with `OperatorsApp::check` in it); the catalog's own, with its terms
  checked; nothing to always allow that always asks; no id twice; a shared
  row one with a row of its own; each local server one Setup can install.
  **One entry that fails refuses the whole list.**

## The signature

A signature beside it, by one of the pinned keys (`published::KEYS`, each 64
hex digits, whose it is, and its form; #2074, #2112). **Each key is taken in
its own form only** (`published::verify_list`), so a signature made for
another purpose never passes for a list's:

| file | form | by |
|---|---|---|
| `catalog/v1.json.sig` | Ed25519's 64 bytes over `v1.json`'s exact bytes | Yuki's offline key |
| `catalog/v1.json.sshsig` | an OpenSSH signature (`ssh-keygen -Y sign`'s SSHSIG), namespace `service-list@vilago.dev` | the install's key, `37c21816…c4fa` |

A harness reads `v1.json.sshsig` first, then `v1.json.sig`, and takes the
list if either verifies; it keeps the signature under its form's name.
Anyone can check the install's with
`ssh-keygen -Y verify -f allowed_signers -I vilago -n service-list@vilago.dev -s v1.json.sshsig < v1.json`,
the `allowed_signers` line being `vilago ssh-ed25519 <the key, as Setup
shows it>`. Builds before #2112's PR A read `v1.json.sig` only.

- **Yuki's, offline.** He made the pair and keeps the private half offline, a
  signer still if the install's is lost.
- **The install's** (#2074, `docs/designs/2026-11-28-signing-the-service-list.md`),
  made in Setup, and pinned by #2112's PR A as an OpenSSH signer only
  (`docs/designs/2026-12-01-general-signing.md`, decision 9). The harness
  holds its private half where no turn reaches. An agent of the operator's
  asks with `sign_service_list`, in its one-to-one with them; the harness
  checks the list (one this build reads, at exactly the next serial, no
  looser than this build's, the cached, the live or the last signed list),
  and on the operator's yes on a card, or their Always allow, writes
  `v1.json.sshsig` beside the file. Always allow covers only an added entry
  that isn't drawn like another, a stricter line, and wording whose every
  new word is a plain one (ASCII letters and digits, `-` or `'` between
  them, ASCII punctuation at the ends), against every list the harness
  knows above the last one it signed, this build's own among them; anything
  else -- a word that isn't plain, a rename, a key page, a link, a moved
  key, a removed entry, a local server's package or settings, any other
  field changed -- gets a card. A key page is read whole, and refused
  unless it's https and its host as a browser parses it is the one
  written.

```sh
# Yuki's, once, offline:
openssl genpkey -algorithm ed25519 -out catalog-key.pem
openssl pkey -in catalog-key.pem -pubout -outform DER | tail -c 32 | xxd -p -c 64
# The second line's output is its entry in published::KEYS.
```

## Taken, kept and used

The harness keeps a fetched list in `$VILAGO_HOME/catalog/` only when:

- its signature verifies with the pinned key;
- its `schema` is one this build reads (`published::SCHEMA`);
- its `serial` is higher than the cached one's and at least this build's
  own (`published::SERIAL`): **no rollback**, even to an older signed list,
  and no second list at one serial. The very list again changes nothing.
  **A cached pair that no longer verifies or reads keeps its floor** (#2117):
  nothing below the serial its own files say is taken;
- every entry passes the checks above;
- **it loosens nothing** (`published::no_looser`) that this build's entry,
  or the cached list's, guards with. Refused, saying which entry and what,
  where it drops a route that always asks, counts a read as a change or
  names others' writing; adds a route that reads though its method changes,
  a GraphQL path, or one a person may always allow; hands its key in,
  offers "read and change freely", takes more kinds of key, is no longer for
  one person only, or becomes shareable; signs in otherwise than it did, on
  another device or through the browser (its endpoints, client or scopes),
  or gains a sign-in; or, for a local server, reads more, takes its key
  elsewhere, or becomes shareable. Loosening one is a release.
  A new entry is checked on its own.

Otherwise the cached list stays, or the built-in one, and nothing else
changes. **A taken list is written so that a stop anywhere leaves the old
pair or the new one** (#2117): the list as `v1.json.next`, then its
signature, then renamed to `v1.json`; the cache reads `v1.json.next` first,
where its signature verifies it. A list that's taken is used at once:
Setup's list, and every connection linked from the catalog, which follows
its entry at its next load (#1374), so a stricter entry reaches it. At each start the cached list is
read again, as strictly, and used if its serial is at least this build's.

## A linked connection's key waits for its person

A taken list is trusted as a release's catalog is, in every field but one:
new entries, stricter routes, a step's text or a link reach Setup and the
linked connections by themselves. (A linked connection keeps every
always-ask route it was linked with, as before.) **It doesn't move a linked
connection's key by itself** (`published::held`). Where the list sends it to
another placement, other places beside it, or a host it doesn't reach yet,
and neither this build's own entry nor the person's linked description does,
the key keeps going where it went until the person OKs the move:

- the connection's facts carry `moves`: `{from: {hosts, goes}, to: {hosts,
  goes}, pin}`, where `goes` is each place its key goes, in plain words;
- the card sends `ponto.accept_move` with `{id, pin}`, answered `ponto.result`.
  The OK takes the move as Replace key would (`catalog::renew`), with the
  key kept, and only the move whose pin the page showed;
- everything else the list says reaches the connection meanwhile;
- **Replace key doesn't take it** (`published::replaced`): while a taken
  list's move waits, a replaced key goes where the key goes now, so only the
  OK moves it.

On the built-in list, a release's entry is followed as before (#1374). A host
a release adds has always waited for Replace key, whose page says so first;
it still does, and it now shows in `moves` too, so it can be OK'd without a
new key.

## Publishing

1. `vilago catalog export --serial N --out v1.json`, with `N` one more than
   the last published serial.
2. It's signed: by the install's key, an agent of his asking with
   `sign_service_list` and Yuki saying yes on its card, into `v1.json.sshsig`;
   or by Yuki offline,
   `openssl pkeyutl -sign -rawin -inkey catalog-key.pem -in v1.json -out v1.json.sig`.
3. `vilago catalog verify v1.json v1.json.sshsig` (or `v1.json.sig`) checks
   it as a harness would take it, stricter-only against the build it runs
   on, and says which pinned key signed it and in which form. `--key HEX`
   takes a key not pinned yet in the form of the signature given; a pinned
   one only in its pinned form, as every harness does (#2117).
4. Deploy publishes the list and its signature to vilago.dev's Pages
   project, at `/catalog/v1.json` and `/catalog/v1.json.sshsig` (or
   `/catalog/v1.json.sig`). A `.sig` that isn't Yuki's for these exact bytes
   is removed.

The operator's agent's steps, with what to do when one fails, are
`docs/signing-vilagos-list.md`. Signing in general, each person with a key
of their own and the list one use of it, is planned in
`docs/designs/2026-12-01-general-signing.md` (#2112).

**A release whose catalog changed raises `published::SERIAL`** above the last
published serial, and its export is what's published next. Otherwise a
cached list with a higher serial would hide the release's own entries, and
an install whose key signed that serial would skip the release's list as
already judged (#2109).
`published::tests::the_built_in_lists_serial_moves_with_it` pins a hash of
the built-in entries and local servers beside `SERIAL`, so a catalog change
fails it until both move.

## Pasted keys

For a pasted key, the built-in schema 3 store descriptions also identify
covered API hosts. The proxy checks the actual host, independently of how
the connection was named or linked. Each pasted value must have one listed
route and field, the exact sibling condition and the indicated name. An
ordinary variable can be read back. A missing or different type, a public
route such as DNS, or any undescribed destination on a covered API host
stops the entire paste before a card or a send. Ordinary requests and
transfers from saved connections keep their existing rules.

- Cloudflare Pages accepts only preview and production variables marked
  `secret_text`. Workers requires that same type on its named secret.
- DigitalOcean App Platform accepts only `SECRET` values at the listed
  app and component environment paths.
- Removing a store disables that route without removing host coverage.
  These rules reuse the shipped descriptions. No signed bytes change.
- An unfamiliar API host still gets a warning. A listed field also gets
  a warning until independently checked. The service can retain a copy
  and return it later. This check does not filter subsequent reads or
  protect service logs or deployed code.

The sealed card applies to one exact send. Each send checks current
fields before spending the approval. A paste binds the body, original
headers, offer and policy version. Change the policy version when the
approval meaning changes. Only a local receipt comes back from this
write, including on provider error. Check an uncertain outcome at the
service before retrying.
