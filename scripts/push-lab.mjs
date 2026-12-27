// What push-check.mjs and push-sim.mjs share: a made-up Apple, made-up push keys and made-up mail.
import crypto from "node:crypto";
import http from "node:http";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { message } from "../mobile/web/tests/world/mail.mjs";

export const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

/** What a phone does: opens a push with the key it made. Written from the format alone. */
export function open(key, a) {
  const id = crypto.createHash("sha256").update("aplos push key 1\n").update(key).digest("hex").slice(0, 16);
  if (a.k !== id) return null;
  const bytes = Buffer.from(a.e, "base64url");
  const d = crypto.createDecipheriv("aes-256-gcm", key, bytes.subarray(1, 13));
  d.setAAD(Buffer.from(`aplos push 1\n${id}`));
  d.setAuthTag(bytes.subarray(-16));
  const plain = Buffer.concat([d.update(bytes.subarray(13, -16)), d.final()]);
  return JSON.parse(plain.subarray(2, 2 + plain.readUInt16BE(0)).toString());
}
export const tagOf = (key, account, conversation) => crypto.createHmac("sha256", key).update(`aplos push tag 1\n${account}\n${conversation}`).digest("base64url").slice(0, 22);

export class Apple {
  got = [];
  /** Answers for the next pushes: a status and a reason, or "silence" (taken, but never answered). */
  answers = [];
  /** Told of each push that is answered. */
  took = null;
  async start(port = 0) {
    this.server = http.createServer((request, response) => {
      const parts = [];
      request.on("data", (part) => parts.push(part));
      request.on("end", () => {
        // A status, a reason, and how long it takes to answer.
        const [status, reason, wait = 0] = [this.answers.shift() ?? 200].flat();
        const text = Buffer.concat(parts).toString();
        this.got.push({ url: request.url, headers: request.headers, text, json: JSON.parse(text), status });
        if (status === "silence") return void request.socket.destroy();
        this.took?.(this.got.at(-1));
        setTimeout(() => response.writeHead(status, { "content-type": "application/json" }).end(reason ? JSON.stringify({ reason }) : ""), wait);
      });
    });
    await new Promise((ready) => this.server.listen(port, "127.0.0.1", ready));
    this.port = this.server.address().port;
    return this;
  }
}

export const pem = () => crypto.generateKeyPairSync("ec", { namedCurve: "P-256" }).privateKey.export({ type: "pkcs8", format: "pem" });
export const named = { key_id: "ABC123DEFG", team_id: "TEAM123456" };

export const iris = { from: "Iris Moen <iris@example.org>", text: "Can you look at this before five?" };

/** A login code's mail as Google hands it on: who sent it is proven by Google's own sealed lines above the
 *  handover. Without them (`proven: false`) it is what anybody could write. */
export function codeMail(code, { to = "alpha", minutes = 0, proven = true, subject = "Your Harbor login code", text = `Your login code is ${code}. It expires in 10 minutes.` } = {}) {
  const at = new Date(Date.now() - minutes * 60_000);
  const passed = "mx.google.com; dkim=pass header.i=@harbor.example header.s=s1 header.b=AbCdEfGh; dmarc=pass (p=REJECT) header.from=harbor.example";
  const sealed = [`Delivered-To: ${to}@inbox-fixture.invalid`, `Received: by 2002:a05:6a10:abcd:b0:5f1:1234:5678 with SMTP id x1csp123456pxb; ${at.toUTCString()}`, `ARC-Authentication-Results: i=1; ${passed}`, `Received: from mail.harbor.example (mail.harbor.example. [192.0.2.10]) by mx.google.com with ESMTPS id a1 for <${to}@inbox-fixture.invalid>; ${at.toUTCString()}`, `Authentication-Results: ${passed}`];
  return `${proven ? `${sealed.join("\r\n")}\r\n` : ""}${message({ to, from: "Harbor <no-reply@harbor.example>", subject, text, date: at })}`;
}
export const sendCode = (world, code, how = {}) => world.put(how.to ?? "alpha", codeMail(code, how), ["INBOX", "UNREAD"]);

/** Until the service has noted that both accounts are caught up: mail from before that is old mail, not new.
 *  It does so a moment after the first sync. */
export async function caughtUp(world) {
  for (let i = 0; i < 150; i++) {
    const store = new DatabaseSync(path.join(world.profile, "inbox.sqlite"), { readOnly: true });
    const { n } = store.prepare("SELECT count(*) AS n FROM arrival_base").get();
    store.close();
    if (n >= 2) return;
    await sleep(200);
  }
  throw new Error("the made-up accounts were never caught up");
}
