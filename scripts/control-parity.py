#!/usr/bin/env python3
"""Compare the live MCP list with offline CLI help and the pre-build UI inventory.
Run on macOS with an isolated running service: control-parity.py BIN_DIR FIXTURE_PROFILE OUTPUT_DIR.
Use the binaries built from this checkout. The Settings render uses its own disposable profile.
"""
import json, os, pathlib, re, subprocess, sys, tempfile
bins, profile, out = (pathlib.Path(arg).resolve() for arg in sys.argv[1:])
ctl = [str(bins / "inboxctl"), "--profile", str(profile)]
meta = {"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"parity-fixture","version":"1"},"io.modelcontextprotocol/clientCapabilities":{}}
req = {"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":meta}}
r = subprocess.run(ctl + ["mcp"],input=json.dumps(req)+"\n",text=True,capture_output=True,check=True)
items=json.loads(r.stdout)["result"]["tools"]
tools={x["name"]:x for x in items}
assert len(items)==len(tools), "duplicate MCP names"
groups=subprocess.check_output(ctl+["help"],text=True)
seen=set()
for line in groups.splitlines():
    if not line.startswith("group="):continue
    group,n=line[6:].rsplit(" controls=",1)
    listed=subprocess.check_output(ctl+["help",group],text=True)
    full=json.loads(subprocess.check_output(ctl+["help",group,"--json"],text=True))
    assert full==[v for v in items if v['x-crypt-group']==group],group
    names=[s[5:].split(" tier=") for s in listed.splitlines() if s.startswith("name=")]
    assert len(names)==int(n)
    for name,tier in names:
        s=tools[name]
        assert name not in seen and s["x-crypt-group"]==group and s["x-crypt-tier"]==tier
        assert s["description"] and s["inputSchema"]["type"]=="object" and isinstance(s["inputSchema"]["properties"],dict)
        seen.add(name)
assert seen==set(tools),sorted(set(tools)-seen)
# The bulk and one-call contracts must be present through both transports, not just
# listed as rows in the coverage report.
for name in ("list_conversations", "search_mail"):
    assert tools[name]["inputSchema"]["properties"]["limit"]["maximum"] == 200, name
bulk = tools["update_conversations"]["inputSchema"]
assert tools["update_conversations"]["annotations"]["idempotentHint"] is False
assert bulk["properties"]["conversations"]["maxItems"] == 200
assert {"query", "account", "mailbox", "split", "limit", "dry_run"} <= bulk["properties"].keys()
for name in ("send_email", "reply", "forward"):
    assert tools[name]["x-crypt-tier"] == "send", name
    assert "path" in tools[name]["inputSchema"]["properties"]["attachments"]["items"]["properties"]
assert "reply_all" in tools["reply"]["inputSchema"]["properties"]
assert "revision" not in tools["discard_draft"]["inputSchema"]["required"]
assert "confirm" in tools["discard_draft"]["inputSchema"]["required"]
for name in ("attach_bytes", "attach_file"):
    assert "path" in tools[name]["inputSchema"]["properties"]
assert "directory" in tools["save_attachments"]["inputSchema"]["properties"]
(out/"catalog.json").write_text(json.dumps(items,indent=2)+"\n")

def descendants(node):
    yield node
    for child in node.get("children", []):
        yield from descendants(child)


def settings_choices():
    # Inspect the same desktop build as the schemas. Never render against the caller's profile.
    with tempfile.TemporaryDirectory() as scratch:
        root = pathlib.Path(scratch)
        (root / "profile").mkdir()
        env = {k: v for k, v in os.environ.items() if not k.startswith(("INBOX_", "RUNE_", "CRYPT_"))}
        env.update(INBOX_PROFILE=str(root / "profile"), RUNE_DIRS_ROOT=str(root / "dirs"),
                   INBOX_SERVICE="0", INBOX_TEST_SERVICE_PORT="0", INBOX_TEST_MESH_PORT="0")
        path = out / "settings-choices.tree.json"
        subprocess.run([str(bins / "inbox"), "--scene", "zen-settings", "--theme", "light",
                        "--size", "1440x900", "--at", "2.1", "--snap", str(out / "settings-choices.png"),
                        "--tree", str(path)], env=env, check=True)
    dialog, = [n for n in descendants(json.loads(path.read_text())["accessibility"])
               if n.get("key") == "settings-dialog"]
    return {n["name"]: [c["name"] for c in descendants(n) if c["role"] == "radio-button"]
            for n in descendants(dialog) if n["role"] == "radio-group"}


checks = {}

def compare(tool, field, schema, offered):
    allowed = schema.get("enum")
    if allowed is None and schema.get("type") == "boolean":
        allowed = [False, True]
    types = schema.get("type")
    if allowed is not None and types is not None:
        types = [types] if isinstance(types, str) else types
        wire_type = {str: "string", bool: "boolean", type(None): "null"}
        allowed = [v for v in allowed if wire_type[type(v)] in types]
    if allowed is None or set(allowed) != set(offered) or len(allowed) != len(offered):
        raise ValueError(f"{tool}.{field}: Settings offers {offered}; control allows {allowed or schema}")
    checks[f"{tool}.{field}"] = offered


# Map displayed words to wire values, never a second list of what is offered.
# Both directions matter: a new UI group or a removed option must fail this check.
groups_in_ui = settings_choices()
labels = {"New mail": "notify", "Dock badge": "badge", "Mode": "appearance", "Theme": "theme", "Accent": "accent",
          "Density": "density", "Text size": "text_size", "Bundles": "bundles", "Sign-in codes": "done_after_copy",
          "Expired sign-in codes & links": "auto_archive_signin_codes", "Shortcut preset": "keybindings_preset",
          "Morning brief": "morning_brief", "Conversations": "reader", "Reduce motion": "reduce_motion", "View": "view_layout",
          "Row layout": "row_lines",
          "From Contacts": "contact_pictures", "From Gravatar": "gravatar"}
translations = {"notify": {"All mail": "All", "People": "People", "Watched only": "Watched", "Off": "Off"},
                "theme": {"OpenCode": "opencode", "Soft": "soft", "Avec": "avec", "T3 Code": "t3code"},
                "text_size": {"90%": "smaller", "100%": "default", "110%": "larger", "125%": "largest"},
                "done_after_copy": {"Keep": False, "Done once copied": True},
                "auto_archive_signin_codes": {"Keep": False, "Auto-archive": True},
                "keybindings_preset": {"Crypt": "crypt", "Gmail": "gmail", "Superhuman": "superhuman"},
                "morning_brief": {"Off": False, "On": True},
                "reduce_motion": {"Off": False, "On": True},
                "row_lines": {"Auto": "auto", "2 lines": "two-line", "1 line": "one-line"},
                "contact_pictures": {"Off": False, "On": True}, "gravatar": {"Off": False, "On": True},
                "bundles": {"Off": False, "On": True}, "open_at_login": {"Off": False, "On": True}}
if "Open at login" in groups_in_ui:  # hidden when the OS doesn't offer a login item
    labels["Open at login"] = "open_at_login"
# A binary switch introduced on the images branch has no named control. If it becomes
# a choice, or is removed, this exception cannot silently skip it.
assert set(groups_in_ui.pop("Load images")) == {"Off", "On"}, "Review the Load images setting"
assert set(groups_in_ui) == set(labels), f"Unmapped or missing Settings groups: {set(groups_in_ui) ^ set(labels)}"
for label, key in labels.items():
    offered = [translations[key][v] if key in translations else v.lower().replace(" ", "_")
               for v in groups_in_ui[label]]
    field = "enabled" if key == "open_at_login" else "value"
    name = "set_" + key
    schema = tools[name]["inputSchema"]["properties"][field]
    if key == "theme":
        # Themes are open-ended ids (user theme files), so the schema names the built-ins as
        # examples and every id must fit its pattern.
        examples = schema.get("examples", [])
        if set(examples) != set(offered) or len(examples) != len(offered):
            raise ValueError(f"{name}.{field}: Settings offers {offered}; control examples {examples}")
        bad = [v for v in offered if not re.fullmatch(schema["pattern"], v)]
        assert not bad, f"{name}.{field}: {bad} don't match {schema['pattern']}"
        checks[f"{name}.{field}"] = offered
        continue
    compare(name, field, schema, offered)


# Secondary sheets populate popup menus on demand. Compare their actual option providers
# in this checkout, including settings whose enums are nested inside an account or rule.
src = pathlib.Path(__file__).resolve().parents[1]
def source(path):
    return (src / path).read_text()

def array_body(text, declaration):
    return re.search(declaration + r"\s*=\s*\[(.*?)\];", text, re.S).group(1)

def variants(text, ty):
    array = array_body(text, rf"const ALL:\s*\[{ty};\s*\d+\]")
    return re.findall(rf"{ty}::(\w+)", array)

accounts = source("apps/desktop/src/accounts.rs")
roles = re.findall(r'"([^"]+)"', array_body(accounts, r"const ROLES:\s*\[&str;\s*\d+\]"))
compare("set_account_role", "role", tools["set_account_role"]["inputSchema"]["properties"]["role"], roles)
tls_wire = dict(re.findall(r"Security::(\w+)\s*=>\s*Tls::(\w+)", accounts))
tls = [tls_wire[v] for v in variants(accounts, "Security")]
assert set(tools["add_imap_account"]["inputSchema"]["required"]) == {"name", "user", "password"}
imap = tools["add_imap_account"]["inputSchema"]["properties"]
compare("add_imap_account", "tls", imap["tls"], tls)
compare("add_imap_account", "smtp.tls", imap["smtp"]["properties"]["tls"], tls)
form = source("apps/desktop/src/parts/accounts.rs")
oauth_filter = re.search(r"let sign_in = .*?matches!\(k,(.*?)\)\)", form, re.S).group(1)
oauth = [v.lower() for v in re.findall(r"Kind::(\w+)", oauth_filter)]
compare("add_account", "kind", tools["add_account"]["inputSchema"]["properties"]["kind"], oauth)

views = source("crates/inbox-core/src/views.rs")
tabs = re.findall(r'rows\("([^"]+)"', array_body(views, r"const SPLIT_SECTIONS:\s*\[SectionSpec;\s*\d+\]"))
compare("set_tab", "value", tools["set_tab"]["inputSchema"]["properties"]["value"], tabs + [None])

rules = source("apps/desktop/src/mail/rules.rs")
kinds = [v.lower() for v in variants(source("crates/inbox-api/src/rules.rs"), "MailKind")]
for tool in ("put_rule", "dry_run_rule"):
    fields = tools[tool]["inputSchema"]["properties"]["rule"]["properties"]
    for field, ty, tag, wire in [("when", "When", "is", "Condition"), ("then", "Then", "do", "Action")]:
        mapping = dict(re.findall(rf"{ty}::(\w+)\s*=>\s*{wire}::(\w+)", rules))
        offered = [mapping[v].lower() for v in variants(rules, ty)]
        cases = [c["properties"] for c in fields[field]["items"]["oneOf"]]
        compare(tool, "rule." + field + "." + tag, {"enum": [c[tag]["const"] for c in cases]}, offered)
        if field == "when":
            kind, = [c for c in cases if c[tag]["const"] == "kind"]
            compare(tool, "rule.when.kind", kind["value"], kinds)

# A hook's events have no menu in Settings: the prompts Settings copies and the tools both name
# the core's own list, so the schemas are held to that.
events = re.findall(r'EventKind::\w+ => "(mail\.\w+)"', source("crates/inbox-core/src/hooks.rs"))
assert len(events) == 9, events
compare("upsert_hook", "on", tools["upsert_hook"]["inputSchema"]["properties"]["on"]["items"], events)
compare("test_hook", "event", tools["test_hook"]["inputSchema"]["properties"]["event"], events)
prompts = source("crates/inbox-core/src/agent_prompts.rs")
assert all(event in prompts for event in events), "The hooks prompt must name every event"
named = set(re.findall(r'"([a-z_]+)"', "".join(re.findall(r"const \w+_TOOLS: &\[&str\] = &\[(.*?)\];", prompts, re.S))))
assert named and named <= set(tools), f"A copied prompt names a tool there isn't: {sorted(named - set(tools))}"

# A new catalog enum needs a UI comparison even if it isn't visible in the default scene.
def enum_paths(schema, path=""):
    if "enum" in schema:
        yield path
    for field, child in schema.get("properties", {}).items():
        yield from enum_paths(child, ".".join(filter(None, [path, field])))
    if "items" in schema:
        yield from enum_paths(schema["items"], path)
    for child in schema.get("oneOf", []):
        tag = child.get("properties", {}).get("is", {}).get("const")
        if tag == "kind":
            yield from enum_paths(child["properties"]["value"], path + ".kind")
        else:
            yield from enum_paths(child, path)

for tool in items:
    if tool["x-crypt-group"] in {"Mail", "Advanced"}:  # mail operations and the raw HTTP transport
        continue
    for field in enum_paths(tool["inputSchema"]):
        assert f"{tool['name']}.{field}" in checks, f"Missing Settings comparison: {tool['name']}.{field}"

# Each row is a user action or a query, not a tool counted twice for two transports.
rows=[]
def row(area,ui,commands,why=""):
    rows.append((area,ui,commands,why))
def choices(area,items):
    for label,key in items:
        row(area,label,"get_"+key+" set_"+key)
choices("Settings",[("Notification scope","notify"),("Dock badge","badge"),("Keep service running","keep_running"),("Composer spellcheck","spellcheck"),("Appearance mode","appearance"),("Theme","theme"),("Accent","accent"),("Text size","text_size"),("Done after copying a code","done_after_copy"),("Auto-archive sign-in codes","auto_archive_signin_codes"),("Keyboard shortcut preset","keybindings_preset"),("Keyboard shortcuts","keybindings"),("Saved snippets","snippets"),("Signatures per address","signatures")])
for label,cmd in [
 ("System notification and mail-link status","get_system_settings"),("Open at login","set_open_at_login"),("Request default mail app","request_default_mail_app"),("Reset appearance","reset_appearance"),
 ("Trusted image senders and domains","list_image_senders allow_images forbid_images"),("Blocked senders","list_quiet block_sender unblock_sender"),("Default send-from","account_state set_default_from"),("Identity status and refresh","account_state refresh_identities"),("Rules and run history","list_rules"),("Create, edit, enable or disable rule","put_rule"),("Preview rule","dry_run_rule"),("Apply rule to existing mail","run_rule"),("Undo rule run","undo_rule_run"),("Delete rule","delete_rule"),("Parse a rule sentence","parse_rule"),
 ("OpenCode local connection","opencode_status connect_opencode disconnect_opencode"),("OpenCode model","opencode_status set_opencode_model"),("Agents and grants (read)","list_agents"),("Agent mail access (accounts, splits, hidden senders)","get_agent_scope set_agent_scope"),("Inspect installed hooks and actions","list_hooks list_actions hook_runs"),("Add, change, test and remove a hook","upsert_hook test_hook remove_hook"),("Server configuration and reach","list_macs get_mac_reach rename_mac set_mac_reach"),("Remove a linked server","remove_mac"),("Remote access","get_remote_access set_remote_access"),("List and revoke devices","list_devices remove_device"),("Nearby servers","list_nearby_servers"),("Account's preferred server","set_preferred_server")]:
    row("Settings",label,cmd)
for label,why in [
 ("Load images automatically","Settings has an On/Off switch; only per-sender exceptions have controls"),
 ("Allow or revoke agent grants, or widen an agent's mail access","Owner control in Settings or local terminal; a control can only narrow access"),("Install executable actions","Owner-configured; only confirmed clearing is exposed"),("Copy a prompt for your agent","Clipboard text for the person to paste; nothing to control"),("Show or regenerate service password","Owner credential"),("Pair another device or approve mesh trust","Owner compares code or issues invitation"),("Open OS privacy/login/system settings","Operating system owns approval"),("Connect to a remote OpenCode endpoint","Owner supplies the remote address in Settings"),("Install an update","Signed release updater, owner only")]: row("Settings",label,"",why)
choices("Views",[("List density","density"),("Zen or Split view","view_layout"),("Row layout","row_lines"),("Split view's list width","split_width"),("Inbox bundles","bundles"),("Navigator visibility","nav_hidden"),("Saved-search split collection","splits"),("Active built-in tab","tab"),("Pinned labels","pinned_labels")])
for label,cmd in [("Mailbox scope","list_mailboxes current_mailbox open_mailbox"),("Current window context","current_view"),("Inbox split counts","split_counts"),("Open saved split","open_split"),("List supported layouts and views","list_views")]:row("Views",label,cmd)
for label,cmd in [("List accounts","list_accounts"),("Sync, history and error state","account_state"),("Retry sync","sync_account"),("Add IMAP incl SMTP","add_imap_account"),("Add Google or Microsoft","add_account sign_in_status"),("Sign in again","sign_in_again"),("Change IMAP password","set_imap_password"),("Rename account","rename_account"),("Remove account","remove_account"),("Folder assignments","account_state set_account_role"),("Enable IMAP writes","allow_account_writes"),("List Google and Microsoft OAuth clients","list_google_clients list_sign_in_clients"),("Register a custom Google client","add_google_client"),("Rename/remove Google client","rename_google_client remove_google_client"),("Adopt existing client","adopt_google_clients"),("Set IMAP From identity","set_imap_identity"),("Choose client for reauthorization","move_google_account")]:row("Accounts",label,cmd)
row("Accounts","Retry credential-store adoption","", "OS keychain prompt is owner-only; automatic adoption is available")
row("Mail","Delegate a website unsubscribe","", "Requires a person to open the site's flow in the desktop")
for label,cmd in [("List and search","list_conversations search_mail search_messages"),("Watch new mail, sends and sync trouble","events_list new_mail"),("Open and read conversation/body","read_conversation read_message"),("Mark, star, pin, label, move, Done and Trash","update_conversations list_pinned"),("Watch threads","watch_thread list_watched_threads"),("Remind me and cancel","snooze_conversation list_snoozes unsnooze_conversation"),("Undo","undo"),("Compose, reply, reply-all, forward","write_draft send_email reply forward"),("List/read drafts","list_drafts read_draft"),("Discard draft","discard_draft"),("Send, undo, later, reschedule","send_draft undo_send send_later reschedule_send list_outgoing cancel_scheduled_send"),("List, add and remove attachments","browse_files list_attachments read_attachment attach_file attach_bytes save_attachments remove_attachment"),("Unsubscribe","unsubscribe"),("Labels","create_label rename_label label_impact delete_label undo_label"),("Follow-up","set_follow_up cancel_follow_up list_follow_ups"),("Mute and screen","list_quiet mute_conversation list_screened choose_sender set_screener"),("Adaptive triage recommendations","list_recommendations sender_insights apply_recommendation dismiss_recommendation")]:row("Mail",label,cmd)
print("| Area | UI action | CLI and MCP |\n|---|---|---|")
counts={}
for area,label,names,why in rows:
    missing=sorted(set(names.split())-seen)
    ok=bool(names) and not missing
    c=counts.setdefault(area,[0,0]); c[not ok]+=1
    result=names if ok else ("Gap: "+(why or ", ".join(missing)))
    print(f"| {area} | {label} | {result} |")
print(f"\n{len(seen)} CLI ↔ MCP definitions; missing schema or differing tier: 0.")
print(f"{len(checks)} UI ↔ control choice fields; 0 differing value sets.")
for field, values in checks.items(): print(f"  {field}: {json.dumps(values)}")
for k,(yes,no) in counts.items(): print(f"{k}: {yes} covered, {no} gaps")
(out/"parity-counts.json").write_text(json.dumps({"tools":len(seen),"areas":counts,"choices":checks},indent=2)+"\n")
