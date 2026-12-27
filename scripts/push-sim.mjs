#!/usr/bin/env node
// Notifications in the iPhone simulator, with nothing real in them and nobody asked outside this computer: the real
// service on a throwaway profile, a made-up mail server, and a made-up Apple that hands each push to `xcrun simctl push`.
// The app makes its own key and registers by itself, as on a phone. Needs Node 22.5 and Bun.
//
//   node scripts/push-sim.mjs start --exe path/to/inbox --device UDID     runs until stopped (Ctrl-C clears up)
//
// and beside it, in another terminal:
//   node scripts/push-sim.mjs app       starts the app with its made-up address
//   node scripts/push-sim.mjs pair      opens a pairing link in it: say yes there, then turn notifications on in Settings
//   node scripts/push-sim.mjs mail      somebody asks something             (LEAVE THE APP FIRST: while it's open, nothing comes)
//   node scripts/push-sim.mjs again     another one in that conversation: takes the place of the first
//   node scripts/push-sim.mjs long      a very long name, subject and text
//   node scripts/push-sim.mjs hard      about something hard: only who wrote
//   node scripts/push-sim.mjs scam      with a warning: nothing may come
//   node scripts/push-sim.mjs other     for the second account
//   node scripts/push-sim.mjs code      a login code, new digits each time
//   node scripts/push-sim.mjs link      a sign-in link: a tap opens the email, never the link
//   node scripts/push-sim.mjs many      eight at once: one summary
//   node scripts/push-sim.mjs read      the last one is read elsewhere: its notification goes
//   node scripts/push-sim.mjs log       what was sent, opened
//   node scripts/push-sim.mjs where     what became of each email at the mail server (Done takes it out of the inbox)
//
// `start --as-sent` hands the pushes on as Apple would, for the helper to open. `simctl push` has not been known to start
// it: then they say "New mail". That is worth one try with every new Xcode.
import { spawn } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { World } from "../mobile/web/tests/world/world.mjs";
import { Apple, caughtUp, iris, named, open, pem, sendCode, sleep } from "./push-lab.mjs";

const [what, ...args] = process.argv.slice(2);
const flag = (name) => (args.includes(`--${name}`) ? args[args.indexOf(`--${name}`) + 1] : undefined);
const bundle = "me.kainoa.aplos.ios";
const world = new World(path.join(os.tmpdir(), "aplos-push-sim"));
const note = path.join(world.dir, "sim.json"), sent = path.join(world.dir, "sent.jsonl");
const kept = () => JSON.parse(fs.readFileSync(note, "utf8"));
const keep = (more) => fs.writeFileSync(note, JSON.stringify({ ...(fs.existsSync(note) ? kept() : {}), ...more }));

/** `simctl`, or what stands in for it where there is no simulator. */
function simctl(command, words, input) {
  return new Promise((done, fail) => {
    const [program, ...first] = command;
    const child = spawn(program, [...first, ...words], { stdio: ["pipe", "inherit", "inherit"], windowsHide: true });
    child.once("error", fail);
    child.once("exit", (code) => (code ? fail(new Error(`simctl ${words[0]}: ${code}`)) : done()));
    child.stdin.end(input);
  });
}

async function start() {
  const [exe, device] = [flag("exe"), flag("device")];
  if (!exe || !fs.existsSync(exe) || !device) throw new Error("start --exe path/to/inbox --device UDID");
  const command = flag("simctl")?.split(" ") ?? ["xcrun", "simctl"], asSent = args.includes("--as-sent");
  const apple = await new Apple().start();
  process.env.INBOX_TEST_APNS = String(apple.port);
  let line = Promise.resolve();
  apple.took = (push) => {
    if (push.status !== 200 || !push.url.endsWith(kept().token)) return;
    fs.appendFileSync(sent, `${JSON.stringify({ at: new Date().toISOString(), tag: push.headers["apns-collapse-id"], a: push.json.a })}\n`);
    const { aps, a } = push.json;
    const payload = asSent ? { aps, a } : { aps: { "content-available": 1 }, a, tag: push.headers["apns-collapse-id"] };
    line = line.then(() => simctl(command, ["push", device, bundle, "-"], JSON.stringify(payload))).catch((error) => console.error(error.message));
  };
  const stop = async () => {
    await world.stop().catch(() => {});
    fs.rmSync(world.dir, { recursive: true, force: true, maxRetries: 30, retryDelay: 100 });
    fs.rmSync(world.mark, { force: true });
    process.exit(0);
  };
  process.on("SIGINT", stop);
  process.on("SIGTERM", stop);
  await world.start({ exe, port: Number(flag("port") ?? 49_881), phone: null });
  await caughtUp(world);
  keep({ token: crypto.randomBytes(32).toString("hex"), device, command });
  await world.route("PUT", "/api/push/key", { p8: pem(), ...named });
  console.log(`ready: ${world.url}. Now: app, pair.`);
}

const studio = "We went through the plans again with everybody last night and wrote down what we thought. ";
const people = ["Ben Ito", "Hannah Okafor", "Mira Lind", "Sasha Petrov", "Lena Brandt", "Theo Marsh", "Yuki Tan", "Rosa Vidal"];
const deliver = async (mail) => {
  const { id, threadId } = await world.deliver(mail);
  keep({ last: { id, threadId, subject: mail.subject, to: mail.to ?? "alpha" }, all: [...(kept().all ?? []), { id, subject: mail.subject, to: mail.to ?? "alpha" }] });
};
const does = {
  start,
  app: async () => {
    const { command, device, token } = kept();
    await simctl(command, ["terminate", device, bundle]).catch(() => {});
    await simctl(command, ["launch", device, bundle, "-push-tryout", `t${token}`]);
  },
  pair: async () => {
    const link = `aplos://pair?${new URLSearchParams({ url: world.url + (await world.pair()).path })}`;
    await simctl(kept().command, ["openurl", kept().device, link]);
  },
  mail: () => deliver({ ...iris, subject: "Can you check the figures?" }),
  again: () => deliver({ ...iris, subject: `Re: ${kept().last.subject}`, text: "One more thing: row 3 looks wrong to me.", thread: kept().last.threadId }),
  long: () => deliver({ from: '"Dr. Maximiliane von Hohenstein-Wittgenstein, Department of Everything Else" <max@example.org>', subject: "Before we meet on Thursday: the agenda, the room, the parking permit and who brings the projector this time", text: `Could you tell me by tomorrow whether this works for you? ${studio.repeat(6)}` }),
  hard: () => deliver({ from: "Imani Osei <imani@clinic.example>", subject: "Your appointment", text: `${"Thank you for coming in on Monday, it was good to see you again. ".repeat(4)}The biopsy shows a tumour, and I would like to talk about the surgery with you. Can you call me today?` }),
  scam: () => deliver({ from: "Aplos Mail <security@aplos-alert.example>", subject: "Your account is on hold", text: "Your account will be closed today. Confirm your password here to keep it: https://aplos-alert.example/password" }),
  other: () => deliver({ from: "Ben Ito <ben@example.net>", subject: "Are you coming on Saturday?", text: "We need to know by Friday how many we are.", to: "beta" }),
  code: async () => {
    const code = String(crypto.randomInt(100_000, 1_000_000)), { id, threadId } = await sendCode(world, code);
    keep({ last: { id, threadId, subject: "Your Harbor login code", to: "alpha" }, all: [...(kept().all ?? []), { id, subject: `code ${code}`, to: "alpha" }] });
    console.log(code);
  },
  link: async () => {
    const subject = "Sign in to Harbor", { id, threadId } = await sendCode(world, "", { subject, text: "Use this link to sign in to your account: https://harbor.example/s/k7f2q9. It expires in 15 minutes." });
    keep({ last: { id, threadId, subject, to: "alpha" }, all: [...(kept().all ?? []), { id, subject, to: "alpha" }] });
  },
  many: () => Promise.all(people.map((name, n) => world.deliver({ from: `${name} <${name.split(" ")[0].toLowerCase()}@example.org>`, subject: `Question ${n + 1}`, text: "Can you answer this today, please?" }))),
  read: async () => {
    const { id, to } = kept().last;
    await world.gmail(to, "POST", `messages/${id}/modify`, { removeLabelIds: ["UNREAD"] });
  },
  log: async () => {
    const phones = JSON.parse(fs.readFileSync(path.join(world.profile, "push.json"), "utf8")).phones.filter((p) => p.apple);
    for (const line of fs.existsSync(sent) ? fs.readFileSync(sent, "utf8").trim().split("\n") : []) {
      const { at, tag, a } = JSON.parse(line);
      console.log(at.slice(11, 19), tag ?? "-", JSON.stringify(phones.map((p) => open(Buffer.from(p.apple.key, "base64url"), a)).find(Boolean) ?? "sealed for a key that is gone"));
    }
  },
  where: async () => {
    for (const { id, subject, to } of kept().all ?? []) console.log(`${(await world.gmail(to, "GET", `messages/${id}`)).labelIds.join(" ")}   ${subject}`);
  },
};
if (!does[what]) throw new Error(`one of: ${Object.keys(does).join(", ")}`);
await does[what]();
if (what === "start") while (true) await sleep(3_600_000);
