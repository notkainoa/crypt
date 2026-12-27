#!/usr/bin/env node
// iPhone notifications from end to end, with nothing real in it: the service on throwaway profiles,
// a made-up mail server, made-up phones, a made-up push key and a made-up Apple on this computer.
// Its parts run side by side, about two minutes in all.
//
//   node scripts/push-check.mjs --exe path/to/inbox [--part once|back|trouble|asleep|full|choices|sorting|codes|quiet|painful|two|mute|orders|revoked|open]
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { World } from "../mobile/web/tests/world/world.mjs";
import { message } from "../mobile/web/tests/world/mail.mjs";
import { Apple, caughtUp, codeMail, iris, named, open, pem, sendCode, sleep, tagOf } from "./push-lab.mjs";

const args = process.argv.slice(2);
const flag = (name) => (args.includes(`--${name}`) ? args[args.indexOf(`--${name}`) + 1] : undefined);
const exe = flag("exe");
if (!exe || !fs.existsSync(exe)) throw new Error("--exe: the built program (cargo build -p inbox-desktop)");
let failed = 0;

class Phone {
  constructor(world) {
    this.world = world;
    this.token = crypto.randomBytes(32).toString("hex");
    this.key = crypto.randomBytes(32);
  }
  async pair() {
    const { path: link } = await this.world.pair();
    const answer = await fetch(this.world.url + link, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ device: "Made-up iPhone" }) });
    this.session = (await answer.json()).token;
    return this;
  }
  async ask(method, body, route = "/api/push") {
    const answer = await fetch(this.world.url + route, { method, headers: { authorization: `Bearer ${this.session}`, accept: "application/json", ...(body ? { "content-type": "application/json" } : {}) }, body: body && JSON.stringify(body) });
    const text = await answer.text();
    return { status: answer.status, body: text ? JSON.parse(text) : null };
  }
  on(more = {}, apple = {}) {
    return this.ask("PUT", { apple: { token: this.token, topic: "me.kainoa.aplos.ios", sandbox: true, key: this.key.toString("base64url"), ...apple }, what: "all", codes: true, show: "words", ...more });
  }
  /** What this phone was sent and Apple took, opened. */
  told(apple, kind) {
    return apple.got.filter((g) => g.status === 200 && g.url.endsWith(this.token)).filter((g) => open(this.key, g.json.a)).map((g) => ({ ...open(this.key, g.json.a), tag: g.headers["apns-collapse-id"], push: g })).filter((s) => !kind || s.kind === kind);
  }
}

async function part(name, port, run) {
  const apple = await new Apple().start();
  const world = new World(path.join(os.tmpdir(), `aplos-push-check-${process.pid}-${name}`));
  // The service this starts sends to the made-up Apple, and to nobody else.
  const background = world.background.bind(world);
  world.background = (command, a, n, options) => background(command, a, n, { ...options, env: { ...options.env, INBOX_TEST_APNS: String(apple.port) } });
  const is = (what, good, more = "") => {
    if (!good) failed += 1;
    console.log(`${good ? "ok  " : "FAIL"} ${name}: ${what}${good ? "" : ` ${typeof more === "string" ? more : JSON.stringify(more)}`}`);
  };
  const until = async (what, look, ms = 25_000) => {
    const end = Date.now() + ms;
    while (Date.now() < end) {
      if (await look()) return is(what, true);
      await sleep(200);
    }
    is(what, false, `not within ${ms / 1000} s; Apple got ${apple.got.length}; the service: ${fs.readFileSync(path.join(world.dir, "service.log"), "utf8").slice(-600)}`);
  };
  try {
    await world.start({ exe, port, phone: null });
    await caughtUp(world);
    await run({ world, apple, is, until, giveKey: (key = pem()) => world.route("PUT", "/api/push/key", { p8: key, ...named }) });
  } catch (error) {
    is("ran to its end", false, error.stack);
  } finally {
    await world.stop().catch(() => {});
    apple.server.closeAllConnections();
    apple.server.close();
    fs.rmSync(world.dir, { recursive: true, force: true, maxRetries: 30, retryDelay: 100 });
    fs.rmSync(world.mark, { force: true });
  }
}
/** Two looks of the service go by. */
const quietly = () => sleep(11_500);
/** Stops the service and makes its accounts three days old. Says how many. */
async function days(world) {
  await world.halt();
  const store = new DatabaseSync(path.join(world.profile, "inbox.sqlite"));
  const { changes } = store.prepare("UPDATE arrival_base SET since_ms = since_ms - ?").run(3 * 86_400_000);
  store.close();
  return Number(changes);
}

const parts = {
  async once({ world, apple, is, until, giveKey }) {
    const [one, two] = [await new Phone(world).pair(), await new Phone(world).pair()];
    is("no push key yet, and it says so", (await one.ask("GET")).body.apple.ready === false);
    is("a phone can't give the push key", (await one.ask("PUT", { p8: pem(), ...named }, "/api/push/key")).status === 403);
    await giveKey();
    is("turned on", (await one.on()).status === 204 && (await two.on()).status === 204);
    const about = (await one.ask("GET")).body.apple;
    is("it says it is on and ready", about.on && about.ready && about.trouble === null, about);
    await quietly();
    is("mail that was here before is no news", apple.got.length === 0, apple.got.length);

    await world.deliver({ ...iris, subject: "A secret subject" });
    await until("both phones are told", () => one.told(apple).length === 1 && two.told(apple).length === 1);
    const [say] = one.told(apple);
    is("who, what and the first words", say.from === "Iris Moen" && say.subject === "A secret subject" && say.preview.startsWith("Can you look") && say.kind === "mail", say);
    is("its tag is the conversation's", say.tag === tagOf(one.key, say.account, say.conversation));
    is("each phone has its own key and tag", open(two.key, say.push.json.a) === null && two.told(apple)[0].tag !== say.tag);
    const { headers, text, url } = say.push;
    is("to the sandbox, as this app is", url.startsWith("/sandbox/3/device/"), url);
    is("Apple can't read it", !/iris|secret|look at|example\.org|alpha/i.test(text + JSON.stringify(headers)), text.slice(0, 300));
    is("signed with the person's key", headers.authorization.startsWith("bearer ") && JSON.parse(Buffer.from(headers.authorization.slice(7).split(".")[0], "base64url")).kid === named.key_id);
    is("headers", headers["apns-push-type"] === "alert" && headers["apns-priority"] === "10" && headers["apns-topic"] === "me.kainoa.aplos.ios", headers);

    await sendCode(world, "482913");
    await until("a login code comes as one", () => one.told(apple, "code").length === 1);
    const [c] = one.told(apple, "code");
    is("with the code and its end", c?.code === "482913" && c.ends > Date.now() && c.preview === undefined, c);
    is("for Apple it looks like any other", c && c.push.text.length === text.length && JSON.stringify(c.push.json.aps) === JSON.stringify(say.push.json.aps) && c.push.headers["apns-push-type"] === "alert");

    await world.halt();
    await world.serve();
    await quietly();
    // The app was opened and says the same again.
    await one.on();
    await quietly();
    is("nothing twice after a restart", one.told(apple).length === 2 && two.told(apple).length === 2, one.told(apple).map((s) => s.kind));
  },

  async back({ world, apple, is, until, giveKey }) {
    const [one, two] = [await new Phone(world).pair(), await new Phone(world).pair()];
    await giveKey();
    await one.on();
    await two.on();
    const sent = await world.deliver({ ...iris, subject: "Read on the Mac" });
    const code = await sendCode(world, "482913");
    await until("told of both", () => one.told(apple).length === 2 && two.told(apple).length === 2);
    const say = one.told(apple, "mail")[0];
    const c = one.told(apple, "code")[0];
    await world.gmail("alpha", "POST", `messages/${sent.id}/modify`, { removeLabelIds: ["UNREAD"] });
    await until("read elsewhere: taken back", () => one.told(apple, "gone").some((s) => s.gone?.includes(say.tag)), 40_000);
    const [gone] = one.told(apple, "gone");
    is("silently", gone?.push.headers["apns-push-type"] === "background" && gone.push.json.aps["content-available"] === 1 && !gone.push.json.aps.alert);
    is("the code stays", gone && !gone.gone.includes(c.tag));

    is("turned off", (await two.ask("DELETE")).status === 204);
    const before = two.told(apple).length;
    await world.gmail("alpha", "POST", `messages/${code.id}/modify`, { removeLabelIds: ["UNREAD"] });
    await world.deliver({ ...iris, subject: "After it was turned off" });
    await until("the other goes on", () => one.told(apple).some((s) => s.subject === "After it was turned off"));
    is("and this one hears nothing", two.told(apple).length === before);
  },

  async trouble({ world, apple, is, until, giveKey }) {
    const phone = await new Phone(world).pair();
    await giveKey();
    await phone.on();
    const all = (subject) => apple.got.filter((g) => open(phone.key, g.json.a)?.subject === subject);
    apple.answers = [[503, "ServiceUnavailable"]];
    await world.deliver({ ...iris, subject: "Busy" });
    await until("Apple is busy: again later, once", () => phone.told(apple).filter((s) => s.subject === "Busy").length === 1, 40_000);
    apple.answers = ["silence"];
    await world.deliver({ ...iris, subject: "No answer" });
    await until("no answer: again, without a second sound", () => all("No answer").length === 2 && open(phone.key, all("No answer")[1].json.a).quiet === true, 40_000);
    is("in place of the first", all("No answer")[0].headers["apns-collapse-id"] === all("No answer")[1]?.headers["apns-collapse-id"]);

    apple.answers = [[400, "BadDeviceToken"]];
    await world.deliver({ ...iris, subject: "Other side" });
    await until("the other of Apple's two services is tried", () => phone.told(apple).some((s) => s.subject === "Other side" && s.push.url.startsWith("/live/")));

    apple.answers = [[403, "InvalidProviderToken"]];
    await world.deliver({ ...iris, subject: "Key refused" });
    await until("a refused key is said to the phone", async () => (await phone.ask("GET")).body.apple.trouble === "key");
    await phone.on();
    is("and still, when the app is opened again", (await phone.ask("GET")).body.apple.trouble === "key");
    await giveKey();
    await until("with a new key it comes after all, once", () => phone.told(apple).filter((s) => s.subject === "Key refused").length === 1);
    is("and all is well", (await phone.ask("GET")).body.apple.trouble === null);

    apple.answers = [[410, "Unregistered"]];
    await world.deliver({ ...iris, subject: "App deleted" });
    await until("the app is gone: forgotten", async () => (await phone.ask("GET")).body.apple.on === false);
    const count = apple.got.length;
    await world.deliver({ ...iris, subject: "Nobody there" });
    await quietly();
    is("and left alone", apple.got.length === count);
    phone.token = crypto.randomBytes(32).toString("hex");
    await phone.on();
    await world.deliver({ ...iris, subject: "New token" });
    await until("with its new token it hears again", () => phone.told(apple).some((s) => s.subject === "New token"));
    const files = fs.readdirSync(world.profile).filter((f) => f.startsWith("push")).map((f) => fs.readFileSync(path.join(world.profile, f), "utf8")).join("");
    const log = fs.readFileSync(path.join(world.dir, "service.log"), "utf8");
    is("no push key beside the phones, nothing said in the log", !files.includes("PRIVATE") && !/PRIVATE|Iris|New token|InvalidProvider/.test(log));
  },

  async asleep({ world, apple, is, until, giveKey }) {
    const phone = await new Phone(world).pair();
    await giveKey();
    await phone.on({ what: "all" });
    const at = (minutes) => new Date(Date.now() - minutes * 60_000);
    const put = (subject, minutes, more = {}) => world.put("alpha", message({ to: "alpha", ...iris, subject, date: at(minutes), ...more }), ["INBOX", "UNREAD"]);
    is("the made-up accounts are days old", (await days(world)) === 2);
    for (let n = 0; n < 8; n++) await put(`Overnight ${n}`, 200 + n);
    await sendCode(world, "111222", { minutes: 90 });
    await world.serve();
    await until("a night asleep is one summary", () => phone.told(apple, "summary").length === 1, 75_000);
    await quietly();
    const told = phone.told(apple).filter((s) => s.kind !== "gone");
    is("and nothing else, no old code either", told.length === 1 && told[0].count >= 8 && told[0].count <= 9, told.map((s) => [s.kind, s.count, s.subject]));
    await put("Just now", 0);
    await until("what comes now comes by itself", () => phone.told(apple, "mail").some((s) => s.subject === "Just now"));
    is("without a second summary", phone.told(apple, "summary").length === 1);
    // Frozen where it stands, as when the Mac's lid shuts.
    world.freeze();
    await put("While frozen", 0);
    await sleep(4000);
    is("nothing while it sleeps", !phone.told(apple).some((s) => s.subject === "While frozen"));
    world.thaw();
    await until("after it, once", () => phone.told(apple, "mail").filter((s) => s.subject === "While frozen").length === 1, 40_000);
  },

  /** After a long sleep mail comes in batches, some of them most of a minute apart. */
  async full({ world, apple, is, until, giveKey }) {
    const phone = await new Phone(world).pair();
    await giveKey();
    await phone.on();
    is("the made-up accounts are days old", (await days(world)) === 2);
    const many = 80;
    for (let n = 0; n < many; n += 20) await Promise.all(Array.from({ length: 20 }, (_, k) => world.put("alpha", message({ to: "alpha", ...iris, subject: `Night ${n + k}`, date: new Date(Date.now() - (200 * 60 + n + k) * 1000) }), ["INBOX", "UNREAD"])));
    await world.serve();
    // It may come in more than one go; the newest summary takes the place of the one before.
    const last = () => phone.told(apple, "summary").at(-1);
    await until("a full night is counted whole", () => last()?.count === many, 60_000);
    is("with one sound, however many batches", phone.told(apple, "summary").filter((s) => !s.quiet).length === 1, phone.told(apple, "summary").map((s) => [s.count, s.quiet]));
    is("in summaries alone, each in place of the last", phone.told(apple, "mail").length <= 1 && new Set(phone.told(apple, "summary").map((s) => s.tag)).size === 1, [phone.told(apple, "mail").length, phone.told(apple, "summary").map((s) => s.count)]);
  },

  async choices({ world, apple, is, until, giveKey }) {
    const [needs, hidden, codes] = [await new Phone(world).pair(), await new Phone(world).pair(), await new Phone(world).pair()];
    await giveKey();
    const bad = async (more, apple2) => (await needs.on(more, apple2)).status;
    is("what isn't a phone's is refused", (await bad({}, { token: "../../x" })) === 400 && (await bad({}, { topic: "a\r\nb" })) === 400 && (await bad({ endpoint: "https://web.push.apple.com/x" })) === 400 && (await bad({}, { key: "c2hvcnQ" })) === 400);
    const { accounts } = (await world.ask("Directory")).Directory;
    const beta = accounts.find((a) => JSON.stringify(a).includes("beta"));
    const id = beta.info?.id ?? beta.id;
    await needs.on({ what: "needs_you", badge: true, muted: [id] });
    await hidden.on({ show: "nothing" });
    await codes.on({ what: "none" });

    // A conversation the person follows, put away since: its new mail comes past the inbox, and is news all the same.
    const first = await world.deliver({ ...iris, subject: "Followed" });
    await until("the first of a conversation is told", () => hidden.told(apple, "mail").length === 1);
    const key = { account: hidden.told(apple)[0].account, id: hidden.told(apple)[0].conversation };
    await world.ask({ WatchThread: { key, on: true } });
    const later = await world.deliver({ ...iris, subject: "Re: Followed", labels: ["UNREAD"], thread: first.threadId });
    await until("one that is followed is told of outside the inbox too", () => needs.told(apple, "mail").some((s) => s.subject === "Re: Followed") && hidden.told(apple, "mail").length === 2);
    await sleep(17_000);
    is("and stays while it is unread", !needs.told(apple).some((s) => s.gone?.includes(tagOf(needs.key, key.account, key.id))));
    await world.gmail("alpha", "POST", `messages/${later.id}/modify`, { removeLabelIds: ["UNREAD"] });
    await world.gmail("alpha", "POST", `messages/${first.id}/modify`, { removeLabelIds: ["UNREAD"] });
    await until("read, it goes", () => needs.told(apple, "gone").some((s) => s.gone?.includes(tagOf(needs.key, key.account, key.id))), 45_000);
  },

  async sorting({ world, apple, is, until, giveKey }) {
    const [needs, hidden, codes] = [await new Phone(world).pair(), await new Phone(world).pair(), await new Phone(world).pair()];
    await giveKey();
    await needs.on({ what: "needs_you", badge: true });
    await hidden.on({ show: "nothing" });
    await codes.on({ what: "none" });
    const subject = "Our new space";
    await world.deliver({ from: "Studio Team <team@studio.example>", subject, text: "We went through the plans again with everybody last night and wrote down what we thought. ".repeat(12) });
    await until("the phone that wants everything is told", () => hidden.told(apple, "mail").length === 1);
    const [h] = hidden.told(apple);
    is("without a word of it", !h.from && !h.subject && !h.preview && !h.code && !!h.conversation, h);
    is("not the one for Needs you, nor the one for codes", needs.told(apple).length === 0 && codes.told(apple).length === 0);
    const view = (await world.ask({ View: { preset: "column", route: { scope: { Mailbox: "@inboxes" }, stack: null, all: true, tab: null, more: false, open: [] }, epoch: 0, after: null, limit: 40, at_revision: null } })).View;
    const row = view.rows.find((r) => r.Thread?.facts.subject === subject).Thread;
    // The service is updated meanwhile: what waits to be sorted isn't forgotten.
    await sleep(6000);
    await world.halt();
    await world.serve();
    await world.ask({ TriageFile: { keys: [row.key], to: { section: "needs_you" } } });
    await until("sorted into Needs you later: told then", () => needs.told(apple, "mail").some((s) => s.subject === subject && s.badge >= 1));
    await quietly();
    is("once, over a restart", needs.told(apple, "mail").filter((s) => s.subject === subject).length === 1);

    // Choosing to hear of everything doesn't throw away what waits to be sorted.
    await world.deliver({ from: "Ravi Menon <ravi@studio.example>", subject: "Waits while it's chosen", text: "We went through the plans again with everybody last night and wrote down what we thought. ".repeat(12) });
    const waits = () => JSON.parse(fs.readFileSync(path.join(world.profile, "push.json"), "utf8")).phones.find((p) => p.apple.token === needs.token).waiting?.length === 1;
    await until("another waits to be sorted", waits);
    await needs.on({ what: "all" });
    await until("and is told of once everything is", () => needs.told(apple, "mail").some((s) => s.subject === "Waits while it's chosen"));

  },

  async quiet({ world, apple, is, until, giveKey }) {
    const phone = await new Phone(world).pair();
    await giveKey();
    await phone.on();
    // As an app or an agent sets them, in the service's own file: around the clock, so that no run falls outside.
    const file = path.join(world.profile, "desktop-preferences.json");
    const hours = (enabled) => fs.writeFileSync(file, JSON.stringify({ revision: 1, values: { quiet_hours: { enabled, start_min: 0, end_min: 1439, days: "every_day" } } }));
    hours(true);
    await world.deliver({ ...iris, subject: "At night" });
    await world.deliver({ from: "Ben Ito <ben@example.net>", text: "No hurry.", subject: "At night, too" });
    await sendCode(world, "482913");
    await until("in quiet hours a code asked for just now comes", () => phone.told(apple, "code").length === 1);
    await quietly();
    is("and nothing else", phone.told(apple).length === 1, phone.told(apple).map((s) => [s.kind, s.subject]));
    hours(false);
    await until("when they end, one summary of what waited", () => phone.told(apple, "summary").length === 1);
    is("with the right number", phone.told(apple, "summary")[0]?.count === 2, phone.told(apple, "summary")[0]);
    await quietly();
    is("and once", phone.told(apple).length === 2);
  },

  async painful({ world, apple, is, until, giveKey }) {
    const [words, who, nothing] = [await new Phone(world).pair(), await new Phone(world).pair(), await new Phone(world).pair()];
    await giveKey();
    await words.on();
    await who.on({ show: "who" });
    await nothing.on({ show: "nothing" });
    const says = (phone, kind = "mail") => phone.told(apple, kind).map((s) => ["from", "subject", "preview", "code", "domain"].filter((k) => s[k]).join(" "));
    await world.deliver({ ...iris, subject: "Lunch on Tuesday" });
    await until("each phone says as much as its person chose", () => says(words)[0] === "from subject preview" && says(who)[0] === "from" && says(nothing)[0] === "");
    // Nothing hard in the subject or the first words: the text says it.
    await world.deliver({ from: "Imani Osei <imani@clinic.example>", subject: "Your appointment", text: `${"Thank you for coming in on Monday, it was good to see you again after all this time. ".repeat(4)}The biopsy shows a tumour, and I would like to talk about the surgery with you.` });
    await until("painful mail says only who wrote", () => says(words)[1] === "from" && says(who)[1] === "from" && says(nothing)[1] === "");
    await sendCode(world, "482913");
    // Its words are only in its HTML.
    await world.deliver({ from: "Imani Osei <imani@clinic.example>", subject: "About Friday", text: " ", html: `<p>${"Thank you for coming in, it was good to see you again. ".repeat(6)}</p><p>The biopsy shows a tumour, and I would like to talk about the surgery with you.</p>` });
    await until("also when only its HTML says so", () => words.told(apple, "mail").filter((s) => s.from === "Imani Osei").length === 2);
    is("only who wrote", says(words).at(-1) === "from", says(words).at(-1));
    // Its plain words say little and end in a signature, which is where the search for painful ones used to end too.
    await world.deliver({ from: "Imani Osei <imani@clinic.example>", subject: "About Monday", text: "Please see the message below.\n\n-- \nThe clinic", html: `<p>${"Thank you for coming in, it was good to see you again. ".repeat(6)}</p><p>The biopsy shows a tumour, and I would like to talk about the surgery with you.</p>` });
    await until("and when a signature stands before it", () => words.told(apple, "mail").filter((s) => s.from === "Imani Osei").length === 3);
    is("only who wrote there too", says(words).at(-1) === "from", says(words).at(-1));
    // Asked about more than are looked at in one go, the rest count as painful too, or one would slip through.
    const [plain, hard] = ["Lunch on Tuesday", null].map((subject) => words.told(apple, "mail").find((s) => (s.subject ?? null) === subject)).map((s) => ({ account: s.account, id: s.conversation }));
    const tender = async (keys) => (await world.ask({ Know: { Tender: { keys } } })).Know.Tender;
    const has = (list, key) => list.some((k) => k.id === key.id);
    const few = await tender([plain, hard]), many = await tender([...Array.from({ length: 500 }, () => plain), hard]);
    is("painful mail is known as such, plain mail isn't, and past the limit all is", has(few, hard) && !has(few, plain) && has(many, hard) && !has(many, plain), [few.length, many.length]);
    await until("a code is there for whoever may see who wrote, and no domain is said to be proven", () => says(words, "code")[0] === "from subject code" && says(who, "code")[0] === "from code" && says(nothing, "code")[0] === "");

    // A stranger writing in this app's own name and asking for a password.
    const before = words.told(apple).length;
    await world.deliver({ from: "Aplos Mail <security@aplos-alert.example>", subject: "Your account is on hold", text: "Your account will be closed today. Confirm your password here to keep it: https://aplos-alert.example/password" });
    const row = async () => (await world.ask({ View: { preset: "column", route: { scope: { Mailbox: "@inboxes" }, stack: null, all: true, tab: null, more: false, open: [] }, epoch: 0, after: null, limit: 40, at_revision: null } })).View.rows.find((r) => r.Thread?.facts.subject === "Your account is on hold")?.Thread;
    await until("a mail with a scam warning is here", async () => !!(await row())?.warning);
    await quietly();
    is("and no phone hears of it", words.told(apple).length === before && !JSON.stringify([words, who, nothing].map((p) => p.told(apple))).includes("on hold"));
  },

  /** The engine gives no answer: its tables are taken away under the running service. Taken for "nothing new", mail
   *  would be lost without a word. */
  async mute({ world, apple, is, until, giveKey }) {
    const [all, needs] = [await new Phone(world).pair(), await new Phone(world).pair()];
    await giveKey();
    await all.on();
    await needs.on({ what: "needs_you" });
    const sql = (text) => {
      const store = new DatabaseSync(path.join(world.profile, "inbox.sqlite"));
      store.exec("PRAGMA busy_timeout=5000; PRAGMA foreign_keys=OFF; PRAGMA legacy_alter_table=ON;");
      store.exec(text);
      store.close();
    };
    const kept = (phone) => JSON.parse(fs.readFileSync(path.join(world.profile, "push.json"), "utf8")).phones.find((p) => p.apple.token === phone.token);
    const place = () => JSON.stringify([all, needs].map((p) => [kept(p).woken, kept(p).told, kept(p).waiting]));
    const fails = (command) => world.ask(command).then(() => false, () => true);
    const studio = { from: "Studio Team <team@studio.example>", text: "We went through the plans again with everybody last night and wrote down what we thought. ".repeat(12) };
    await world.deliver({ ...studio, subject: "Waits to be sorted" });
    await until("one phone is told, for the other it waits", () => all.told(apple, "mail").length === 1 && kept(needs).waiting?.length === 1);
    const { key } = { key: { account: all.told(apple)[0].account, id: all.told(apple)[0].conversation } };

    // It can say what came, and not what became of it.
    let before = place();
    sql("ALTER TABLE pinned_conversation RENAME TO pinned_away; CREATE TABLE pinned_conversation(x);");
    is("(the engine can't give rows)", await fails({ Summaries: { scope: "@inboxes", keys: [key] } }));
    await world.deliver({ ...iris, subject: "Came meanwhile" });
    await quietly();
    is("without rows nobody is told and nothing moves", place() === before && apple.got.length === 1, [before, place(), apple.got.length]);
    sql("DROP TABLE pinned_conversation; ALTER TABLE pinned_away RENAME TO pinned_conversation;");
    await until("then it comes after all", () => all.told(apple, "mail").some((s) => s.subject === "Came meanwhile"));

    // It can't even say what came. The mail is there, and Apple was too busy for it.
    apple.answers = [[503, "ServiceUnavailable"]];
    await world.deliver({ ...iris, subject: "Apple was busy" });
    await until("a push that Apple is too busy for", () => apple.got.some((g) => g.status === 503) && kept(needs).woken === 3);
    before = place();
    sql("ALTER TABLE arrival RENAME TO arrival_away;");
    is("(the engine can't say what came)", await fails({ NewMail: { after: 0, limit: 10, for_notification: false } }));
    const count = apple.got.length;
    await sleep(18_000);
    is("without the feed nobody is told and nothing moves", place() === before && apple.got.length === count, [before, place(), apple.got.length - count]);
    sql("ALTER TABLE arrival_away RENAME TO arrival;");
    await until("then it comes after all", () => all.told(apple, "mail").some((s) => s.subject === "Apple was busy"));
    await world.ask({ TriageFile: { keys: [key], to: { section: "needs_you" } } });
    await until("and what waited to be sorted, too", () => needs.told(apple, "mail").some((s) => s.subject === "Waits to be sorted"));
    await quietly();
    const said = (phone) => phone.told(apple, "mail").map((s) => s.subject).sort();
    is("each of them once", JSON.stringify(said(all)) === JSON.stringify(["Apple was busy", "Came meanwhile", "Waits to be sorted"]) && said(needs).filter((s) => s === "Waits to be sorted").length === 1, [said(all), said(needs)]);
  },

  /** The app has a connection: it shows new mail itself, if somebody is really there. */
  async open({ world, apple, is, until, giveKey }) {
    const [lives, leaves, dead] = [await new Phone(world).pair(), await new Phone(world).pair(), await new Phone(world).pair()];
    await giveKey();
    for (const phone of [lives, leaves, dead]) await phone.on();
    const connect = async (phone) => {
      const socket = new WebSocket(`${world.url.replace("http", "ws")}/api/connect`, { headers: { authorization: `Bearer ${phone.session}` } });
      await new Promise((done, fail) => ([socket.onopen, socket.onerror] = [done, fail]));
      return socket;
    };
    // A connection whose other end is gone: it takes everything and never answers a ping.
    const silent = await new Promise((done, fail) => {
      const request = http.request(`${world.url}/api/connect`, { headers: { authorization: `Bearer ${dead.session}`, connection: "Upgrade", upgrade: "websocket", "sec-websocket-version": "13", "sec-websocket-key": crypto.randomBytes(16).toString("base64") } });
      request.once("upgrade", (_, socket) => done(socket.on("error", () => {}).resume())).once("error", fail).end();
    });
    const opened = Date.now();
    const [living, leaving] = [await connect(lives), await connect(leaves)];
    await sleep(5000);
    await world.deliver({ ...iris, subject: "Is anybody there?" });
    const kept = (phone) => JSON.parse(fs.readFileSync(path.join(world.profile, "push.json"), "utf8")).phones.find((p) => p.apple.token === phone.token);
    // As soon as the service has it, one app is left.
    const has = async () => (await world.ask({ NewMail: { after: 0, limit: 10, for_notification: false } })).Arrivals.items.length === 1;
    while (!(await has())) await sleep(50);
    leaving.close();
    // Somebody waits for this one now: it doesn't wait until the dead connection is found out.
    const coded = Date.now();
    const { threadId } = await sendCode(world, "482913");
    await until("an app that was just being left is told after all", () => leaves.told(apple, "mail").length === 1, 15_000);
    is("while for one that says nothing it's waited, and nothing moves", dead.told(apple).length === 0 && kept(dead).woken === 0, kept(dead).woken);
    await until("but a login code goes first", () => dead.told(apple, "code").length === 1, 25_000);
    console.log(`     (after ${Math.round((Date.now() - coded) / 1000)} s)`);
    is("the mail before it still waits, and the connection is still open", dead.told(apple, "mail").length === 0 && kept(dead).woken === 0 && !silent.destroyed && !silent.readableEnded);
    // Another one, in the same conversation: that must not bring back the first.
    await world.put("alpha", codeMail("771204"), ["INBOX", "UNREAD"], threadId);
    await until("and the next code", () => dead.told(apple, "code").length === 2, 25_000);
    await until("a living app has it: settled at its next sign of life", () => kept(lives).woken === 3, 30_000);
    living.close();
    await until("a dead connection is found out, and the phone told", () => dead.told(apple, "mail").length === 1, 80_000 - (Date.now() - opened));
    await quietly();
    is("the living one was never told, not even after it was closed", lives.told(apple).length === 0);
    is("the others were told of each mail once", [leaves, dead].every((p) => p.told(apple, "mail").length === 1 && JSON.stringify(p.told(apple, "code").map((s) => s.code)) === JSON.stringify(["482913", "771204"])), [leaves, dead].map((p) => p.told(apple).map((s) => s.code ?? s.subject ?? s.kind)));
    silent.destroy();
  },

  /** Orders of events in which a mail came twice, or never. */
  async orders({ world, apple, is, until, giveKey }) {
    const [phone, needs] = [await new Phone(world).pair(), await new Phone(world).pair()];
    await giveKey();
    await phone.on();
    const kept = (p) => JSON.parse(fs.readFileSync(path.join(world.profile, "push.json"), "utf8")).phones.find((k) => k.apple.token === p.token);
    const subjects = (p) => p.told(apple, "mail").map((s) => s.subject);

    // Two in one conversation and one in another are there at one look, and Apple takes only the first of the two pushes.
    await quietly();
    await world.halt();
    apple.answers = [200, [503, "ServiceUnavailable"]];
    const { threadId } = await world.put("alpha", message({ to: "alpha", ...iris, subject: "Plans", date: new Date() }), ["INBOX", "UNREAD"]);
    await world.put("alpha", message({ to: "alpha", ...iris, subject: "Re: Plans", date: new Date() }), ["INBOX", "UNREAD"], threadId);
    await world.put("alpha", message({ to: "alpha", from: "Ben Ito <ben@example.net>", text: "Hi", subject: "Keys", date: new Date() }), ["INBOX", "UNREAD"]);
    await world.serve();
    await until("the refused one comes at the next try", () => subjects(phone).includes("Keys"), 45_000);
    await quietly();
    is("and the older of two in one conversation isn't told after the newer", JSON.stringify(subjects(phone)) === JSON.stringify(["Re: Plans", "Keys"]), subjects(phone));

    // A push to an old address is answered "gone" while the phone gives its new one.
    apple.answers = [[410, "Unregistered", 4000]];
    await world.deliver({ ...iris, subject: "Moved" });
    const old = phone.token;
    while (apple.got.at(-1)?.status !== 410) await sleep(50);
    phone.token = crypto.randomBytes(32).toString("hex");
    await phone.on();
    await sleep(6000);
    is("a late answer about the old address leaves the new one alone", (await phone.ask("GET")).body.apple.on === true && !!kept(phone));
    await until("which hears of it", () => subjects(phone).includes("Moved"));
    is("the old one is left alone", apple.got.at(-1).url.endsWith(phone.token) && old !== phone.token);

    // It waited to be sorted, and the computer slept for two hours before that was done.
    await needs.on({ what: "needs_you" });
    await world.deliver({ from: "Studio Team <team@studio.example>", subject: "Before the lid closed", text: "We went through the plans again with everybody last night and wrote down what we thought. ".repeat(12) });
    await until("a mail waits to be sorted", () => kept(needs).waiting?.length === 1);
    const { key } = (await world.ask({ NewMail: { after: 0, limit: 20, for_notification: false } })).Arrivals.items.find((a) => a.subject === "Before the lid closed");
    await world.halt();
    const file = path.join(world.profile, "push.json"), all = JSON.parse(fs.readFileSync(file, "utf8"));
    for (const p of all.phones) for (const w of p.waiting ?? []) w.since -= 2 * 3_600_000;
    fs.writeFileSync(file, JSON.stringify(all));
    await world.serve();
    await quietly();
    await world.ask({ TriageFile: { keys: [key], to: { section: "needs_you" } } });
    await until("it is told of all the same", () => subjects(needs).includes("Before the lid closed"));
  },

  /** A phone that is signed out from the Mac, while something waits for it. */
  async revoked({ world, apple, is, until, giveKey }) {
    const [stays, goes] = [await new Phone(world).pair(), await new Phone(world).pair()];
    await giveKey();
    for (const phone of [stays, goes]) await phone.on({ what: "needs_you" });
    const file = () => fs.readFileSync(path.join(world.profile, "push.json"), "utf8");
    const kept = (phone) => JSON.parse(file()).phones.find((p) => p.apple.token === phone.token);
    await world.deliver({ from: "Studio Team <team@studio.example>", subject: "Sorted later", text: "We went through the plans again with everybody last night and wrote down what we thought. ".repeat(12) });
    await until("for both phones it waits to be sorted", () => kept(stays).waiting?.length === 1 && kept(goes).waiting?.length === 1);
    const view = (await world.ask({ View: { preset: "column", route: { scope: { Mailbox: "@inboxes" }, stack: null, all: true, tab: null, more: false, open: [] }, epoch: 0, after: null, limit: 40, at_revision: null } })).View;
    const { key } = view.rows.find((r) => r.Thread?.facts.subject === "Sorted later").Thread;
    await world.revoke(kept(goes).device);
    await world.ask({ TriageFile: { keys: [key], to: { section: "needs_you" } } });
    await sendCode(world, "482913");
    await until("the phone that stays is told of both", () => stays.told(apple, "mail").some((s) => s.subject === "Sorted later") && stays.told(apple, "code").length === 1);
    await quietly();
    const went = apple.got.filter((g) => g.url.endsWith(goes.token));
    is("the one that was signed out hears nothing but that, not even what waited", went.length === 1 && open(goes.key, went[0].json.a)?.kind === "signed_out", went.length);
    is("and nothing of it is kept", !file().includes(goes.token) && !file().includes(goes.key.toString("base64url")));
    is("nor may it ask", (await goes.ask("GET")).status === 401);

    // Three mails for a phone and a slow connection to Apple: signed out in the middle of it.
    const [lost, leaves] = [await new Phone(world).pair(), await new Phone(world).pair()];
    await stays.ask("DELETE");
    await lost.on();
    const to = (p) => apple.got.filter((g) => g.url.endsWith(p.token)), silent = (p) => to(p).filter((g) => g.headers["apns-push-type"] === "background");
    apple.answers = [[200, "", 5000]];
    await Promise.all([1, 2, 3].map((n) => world.deliver({ from: `Person ${n} <p${n}@example.org>`, subject: `Mail ${n}`, text: "Hello." })));
    while (!to(lost).length) await sleep(50);
    apple.answers = [[503, "ServiceUnavailable"]];
    await world.revoke(kept(lost).device);
    is("its key and address are gone from here at once", !file().includes(lost.token) && !file().includes(lost.key.toString("base64url")));
    await quietly();
    is("signed out in the middle of a round, it gets no more of it", to(lost).filter((g) => g.headers["apns-push-type"] === "alert").length === 1, to(lost).length);
    await until("one last silent push asks it to look for itself", () => silent(lost).length === 1 && silent(lost)[0].status === 503 && open(lost.key, silent(lost)[0].json.a)?.kind === "signed_out");
    await quietly();
    is("once, whatever Apple says", silent(lost).length === 1);
    // A phone that signs itself out needs none.
    await leaves.on();
    await leaves.ask("POST", undefined, "/auth/logout");
    await quietly();
    is("a phone that signed itself out gets none", to(leaves).length === 0 && !file().includes(leaves.token), to(leaves).length);
  },

  /** One phone that moves from one server to another, while the first can't be told. */
  async two({ world, apple, is, until, giveKey }) {
    const other = new World(`${world.dir}-other`);
    other.background = (command, a, n, options) => World.prototype.background.call(other, command, a, n, { ...options, env: { ...options.env, INBOX_TEST_APNS: String(apple.port) } });
    try {
      await other.start({ exe, port: world.state.port + 1, phone: null });
      await caughtUp(other);
      await giveKey();
      await other.route("PUT", "/api/push/key", { p8: pem(), ...named });
      const old = await new Phone(world).pair();
      await old.on();
      await world.deliver({ ...iris, subject: "Before" });
      await until("the first server tells the phone", () => old.told(apple).length === 1);
      // The same phone and the same address of Apple's; a key of its own for each server.
      const now = await new Phone(other).pair();
      now.token = old.token;
      await now.on();
      const stop = (word) => fetch(`${world.url}/api/push/stop`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ stop: word }) });
      const word = (key) => crypto.createHmac("sha256", key).update("aplos push stop 1\n").digest("base64url");
      is("a wrong word stops nothing, and isn't told so", (await stop(word(now.key))).status === 204 && (await old.ask("GET")).body.apple.on);
      is("the right one does, with no sign-in", (await stop(word(old.key))).status === 204 && !(await old.ask("GET")).body.apple.on);
      const count = apple.got.length;
      await Promise.all([world, other].map((w) => w.deliver({ ...iris, subject: "On both servers" })));
      await until("the second server tells it", () => now.told(apple, "mail").length === 1);
      await quietly();
      is("one notification, not two", apple.got.length === count + 1, apple.got.length - count);
    } finally {
      await other.stop().catch(() => {});
      fs.rmSync(other.dir, { recursive: true, force: true, maxRetries: 30, retryDelay: 100 });
      fs.rmSync(other.mark, { force: true });
    }
  },

  async codes({ world, apple, is, until, giveKey }) {
    const [needs, hidden, codes] = [await new Phone(world).pair(), await new Phone(world).pair(), await new Phone(world).pair()];
    await giveKey();
    const beta = (await world.ask("Directory")).Directory.accounts.find((a) => JSON.stringify(a).includes("beta"));
    await needs.on({ what: "needs_you", muted: [beta.info?.id ?? beta.id] });
    await hidden.on({ show: "nothing" });
    await codes.on({ what: "none" });
    await sendCode(world, "482913");
    await until("codes reach those who want them", () => codes.told(apple, "code").length === 1 && needs.told(apple, "code").length === 1 && hidden.told(apple, "code").length === 1);
    is("and a hidden one says no code", hidden.told(apple, "code")[0]?.code === undefined);
    const count = needs.told(apple).length;
    await sendCode(world, "553311", { to: "beta" });
    await until("another account's reaches the others", () => codes.told(apple, "code").length === 2);
    await quietly();
    is("a muted account says nothing", needs.told(apple).length === count);

    const wanted = codes.told(apple).length;
    await sendCode(world, "660099", { proven: false });
    // As on the Mac. What it can't say is that it's proven.
    await until("a code from a sender nobody vouches for comes as on the Mac", () => codes.told(apple, "code").length === wanted + 1);
    is("and nothing says that it's proven", codes.told(apple, "code").every((s) => s.domain === undefined));

    // A sign-in link counts as on the Mac: on the sender's own site, and said, never sent.
    await world.put("alpha", codeMail("", { subject: "Sign in to Harbor", text: "Use this link to sign in to your account: https://harbor.example/s/k7f2q9. It expires in 15 minutes." }), ["INBOX", "UNREAD"]);
    await until("a sign-in link is told of", () => [needs, hidden, codes].every((p) => p.told(apple, "link").length === 1));
    is("by who and what for, never the link", codes.told(apple, "link")[0]?.subject === "Sign in to Harbor" && hidden.told(apple, "link")[0]?.subject === undefined && [needs, hidden, codes].every((p) => p.told(apple).every((s) => !JSON.stringify({ ...s, push: null }).includes("k7f2q9") || s.kind === "mail")), codes.told(apple, "link").map((s) => ({ ...s, push: null })));

    // Signs of more than one byte right before the code: the search for it once fell over them, and with it the inbox.
    for (const [code, text] of [["118822", "Here’s your code: 118822"], ["227733", "🔐 Your code：　227733"], ["338844", "Your login code is\u00a0338844."]]) {
      await world.put("alpha", codeMail(code, { text }), ["INBOX", "UNREAD"]);
      await until(`a code after ${JSON.stringify(text.slice(0, -6))}`, () => codes.told(apple, "code").some((s) => s.code === code));
    }

    // The first words can end in the middle of the digits, wherever that is: all of them come, or none.
    const lengths = [170, 176, 182, 188], long = lengths.map((_, n) => `90551${n}`);
    for (const [n, length] of lengths.entries()) {
      const before = "Somebody is signing in to your account and we want to be sure it is you. ".repeat(4).slice(0, length - 20).trimEnd();
      await world.put("alpha", codeMail(long[n], { text: `${before}. Your login code is ${long[n]}. It expires in 10 minutes.` }), ["INBOX", "UNREAD"]);
    }
    const late = () => codes.told(apple, "code").slice(-lengths.length);
    await until("login mail whose first words end near the code is told of", () => codes.told(apple, "code").length === wanted + 4 + lengths.length, 40_000);
    is("with all of the code or none of it", late().every((s) => s.code === undefined || long.includes(s.code)), late().map((s) => s.code));

    // Two Macs: the phone's key for each is its own, so neither can speak for the other.
    const other = new Phone(world);
    is("a push from another Mac can't be opened with this one's key", open(other.key, codes.told(apple, "code")[0].push.json.a) === null);
  },
};

const wanted = flag("part")?.split(",") ?? Object.keys(parts);
// Six at a time: each has a service and a mail server of its own.
const waiting = wanted.map((name, n) => () => part(name, 49_951 + n * 3, parts[name]));
await Promise.all(Array.from({ length: 6 }, async () => {
  for (let next = waiting.shift(); next; next = waiting.shift()) await next();
}));
console.log(failed ? `${failed} failed` : "all good");
process.exit(failed ? 1 : 0);
