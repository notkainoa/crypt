// A stand-in iPhone for trying "Connect your iPhone" on one computer, with made-up mail only.
//   node scripts/phone-standin.mjs 'aplos://pair?v=1&k=…&c=…&a=127.0.0.1:49955'
// It asks with the code, shows its six digits, waits for the Mac's answer, signs in by its key and
// reads how many accounts there are. It keeps nothing.
//
// The service and the app for it, on a profile of their own (a development build):
//   INBOX_DEMO=1 INBOX_SERVICE=1 INBOX_TEST_MESH_PORT=49955 RUNE_DIRS_ROOT=<an empty folder> <target>/debug/inbox
// INBOX_TEST_MESH_PORT lets this computer's own address stand in for Tailscale's.
// INBOX_TEST_MESH_LID=1 makes it a laptop that sleeps when it's closed.
// STANDIN_LINK (a file holding the link) can take the place of the argument.
import { createHash, generateKeyPairSync, randomBytes, sign, X509Certificate } from "node:crypto";
import { readFileSync } from "node:fs";
import { request } from "node:https";

const link = new URL(process.argv[2] ?? readFileSync(process.env.STANDIN_LINK, "utf8").trim());
const [mac, code, place] = ["k", "c", "a"].map((name) => link.searchParams.get(name));
const [host, port] = place.split(",")[0].split(":");
const model = process.env.STANDIN_MODEL ?? "iPhone 18 Pro";
const sha = (...parts) => createHash("sha256").update(Buffer.concat(parts.map((p) => Buffer.from(p)))).digest();

/** A P-256 key's point, 65 bytes. */
const point = (key) => key.export({ type: "spki", format: "der" }).subarray(-65);
const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "P-256" });
const mine = point(publicKey), device = sha(mine).toString("hex").slice(0, 16);
const server = `s_${Buffer.from(mac, "base64url").toString("hex").slice(0, 16)}`;
const signed = (...lines) => sign("sha256", Buffer.from(lines.join("\n")), privateKey).toString("base64url");

let theirs;
/** One request, held to the Mac's key: nothing is sent to anybody else. */
const post = (path, body, token) => new Promise((done, failed) => {
  const text = JSON.stringify(body);
  const headers = { "content-type": "application/json", "content-length": Buffer.byteLength(text), ...(token && { authorization: `Bearer ${token}` }) };
  const asked = request({ host, port, path, method: "POST", headers, rejectUnauthorized: false, agent: false }, (answer) => {
    let said = "";
    answer.on("data", (d) => (said += d)).on("end", () => done({ status: answer.statusCode, body: said ? JSON.parse(said) : null }));
  });
  asked.on("error", failed);
  asked.on("socket", (socket) => socket.once("secureConnect", () => {
    const shown = point(new X509Certificate(socket.getPeerCertificate().raw).publicKey);
    if (sha(shown).toString("base64url") !== mac) return asked.destroy(new Error("another computer answers there"));
    theirs = shown;
    asked.end(text);
  }));
});

const at = `${host}:${port}`, nonce = randomBytes(32);
const asked = await post("/auth/phone/ask", { code, name: "iPhone", model, key: mine.toString("base64url"), commitment: sha("inbox-pair-commit-v1", mine, nonce).toString("base64url"), signature: signed("inbox-device-pair-v1", server, code, at) });
if (asked.status !== 200) throw new Error(`asking: ${asked.status} ${asked.body?.error}`);
// Only now that the Mac has chosen its own: whoever stood between could otherwise choose to match.
const opened = await post("/auth/phone/open", { id: asked.body.id, nonce: nonce.toString("base64url") });
if (opened.status !== 200) throw new Error(`opening: ${opened.status} ${opened.body?.error}`);
const digits = sha("inbox-pair-code-v1", mine, nonce, theirs, Buffer.from(asked.body.nonce, "base64url")).readBigUInt64BE() % 1000000n;
console.log(`${model} shows ${String(digits).padStart(6, "0").replace(/(...)/, "$1 ")}`);

let state = "waiting";
while (state === "waiting") state = (await post("/auth/phone/wait", { id: asked.body.id })).body.state ?? "gone";
console.log(`the Mac said: ${state}`);
if (state !== "allowed") process.exit(1);

const question = (await post("/auth/key/challenge", { device })).body;
const session = await post("/auth/key/session", { device, nonce: question.nonce, signature: signed("inbox-device-session-v1", server, question.nonce, at) });
const directory = await post("/api/command", { command: "Directory" }, session.body.token);
console.log(`signed in; the mailbox answers with ${directory.body.answer?.Directory?.accounts?.length ?? "no"} accounts`);
