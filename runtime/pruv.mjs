// The pruv runtime for Node's test runner. Written by `pruv compile`; do not edit.
//
//   PRUV_BASE_URL   where the app is running, for example http://127.0.0.1:3000
//   PRUV_ACTORS     test users (default: pruv.actors.json in the current folder)
//   PRUV_RESULTS    append one JSON line per check to this file (optional)
//
// A check ends in one of three ways. `violated` fails the test. `inconclusive`
// skips it with a reason, because a check that could not run is not a pass.
import { randomBytes, randomUUID } from "node:crypto";
import { appendFileSync, readFileSync } from "node:fs";
import { test } from "node:test";

const TOKEN_NAMES = ["token", "access_token", "accessToken", "jwt", "plainTextToken"];
const TIMESTAMPS = ["updated_at", "updatedat", "last_seen_at", "last_used_at"];

const base = (process.env.PRUV_BASE_URL ?? "").replace(/\/+$/, "");
const actors = new Map();
const sessions = new Map();

class Inconclusive extends Error {}
class Violated extends Error {}

export function suite({ login }) {
  return function check({ id, steps }) {
    test(id, async (t) => {
      const started = Date.now();
      const trace = [];
      let outcome = "held";
      let reason = "";
      try {
        await run(steps, login, trace);
      } catch (error) {
        outcome = error instanceof Violated ? "violated" : "inconclusive";
        reason = error instanceof Violated || error instanceof Inconclusive ? error.message : `the check itself failed: ${error.message}`;
      }
      if (process.env.PRUV_RESULTS) {
        appendFileSync(process.env.PRUV_RESULTS, JSON.stringify({ id, outcome, reason, ms: Date.now() - started, trace }) + "\n");
      }
      if (outcome === "violated") throw new Error(reason);
      if (outcome === "inconclusive") t.skip(reason);
    });
  };
}

async function run(steps, login, trace) {
  const kept = { run: randomBytes(6).toString("hex"), uuid: randomUUID() };
  // Set when an attack was answered in a way that does not settle the matter.
  let doubt = "";
  for (const step of steps) {
    const [method, path] = split(render(step.send, kept));
    const request = { method, path, headers: render(step.headers ?? {}, kept), json: render(step.json, kept) };
    const token = await signIn(step.as, login);
    const copies = await Promise.all(Array.from({ length: step.times ?? 1 }, () => send(request, token)));
    const answer = copies[0];
    trace.push({ phase: step.phase, does: step.does, as: step.as, request: `${method} ${path}`, status: copies.map((c) => c.status).join(" "), body: answer.text.slice(0, 300) });

    const problem = judge(step, answer, kept);
    if (problem) {
      const text = `${step.does} (${method} ${path}): ${problem.text}`;
      if (step.phase === "setup") throw new Inconclusive(`setup failed. ${text}`);
      if (step.phase === "control") throw new Inconclusive(`the legitimate request did not work, so the refusal proves nothing. ${text}`);
      if (problem.settled) throw new Violated(doubt ? `${doubt.replace(", but no change was seen", "")}. Then ${text}` : text);
      doubt ||= text;
    }
    if (step.keep) {
      const found = pick(step, answer, kept);
      if (!found || found.id === undefined) throw new Inconclusive(`${step.does} (${method} ${path}): the answer holds no record with an id`);
      kept[step.keep] = found;
    }
    if (step.keep_count) kept[step.keep_count] = counted(step, answer, kept);
  }
  if (doubt) throw new Inconclusive(doubt);
}

// Returns nothing when the expectation holds. `settled` means the law is broken for certain.
function judge(step, answer, kept) {
  const { status } = answer;
  const good = status >= 200 && status < 300;
  const refusal = status >= 400 && status < 500 && ![401, 419, 429].includes(status);
  const expect = render(step.expect, kept);
  const settled = (text) => ({ settled: true, text });
  const unsettled = (text) => ({ settled: false, text });
  const needsGood = () => (good ? null : unsettled(`answered ${status} ${answer.text.slice(0, 160)}`));

  switch (expect.is) {
    case "anything":
      return null;
    case "answered":
      return good || refusal ? null : unsettled(`answered ${status}, which is neither a refusal nor a success`);
    case "ok":
      return needsGood();
    case "refused":
      if (refusal) return null;
      if (good && expect.accepting_is_enough) return settled(`was accepted with ${status}`);
      if (good) return unsettled(`was accepted with ${status}, but no change was seen`);
      return unsettled(`answered ${status}, which is neither a refusal nor a success`);
    case "refused-or-empty": {
      if (refusal || (good && isEmpty(answer.body))) return null;
      if (!good) return unsettled(`answered ${status}, which is neither a refusal nor a success`);
      if (expect.id === undefined || same(record(answer.body)?.id, expect.id)) return settled(`got the record, with ${status}`);
      return unsettled(`answered ${status} with something other than the record`);
    }
    case "not-empty":
      return needsGood() ?? (isEmpty(answer.body) ? unsettled("the answer is empty") : null);
    case "rows-have":
      return needsGood() ?? (hasRow(answer.body, expect.id) ? null : unsettled(`the list does not show record ${expect.id}; it may be paged`));
    case "rows-lack":
      if (refusal) return null;
      return needsGood() ?? (hasRow(answer.body, expect.id) ? settled(`the list shows record ${expect.id} of the other tenant`) : null);
    case "same-as": {
      if (status === 404) return settled("the record is gone");
      const problem = needsGood();
      if (problem) return problem;
      const found = pick(step, answer, kept);
      if (!found) return settled("the record is gone");
      const changed = differences(kept[expect.kept], found);
      return changed.length ? settled(`the record changed: ${changed.join(", ")}`) : null;
    }
    case "field": {
      const got = pick(step, answer, kept)?.[expect.name];
      return needsGood() ?? (same(got, expect.value) ? null : unsettled(`${expect.name} is ${JSON.stringify(got)}, wanted ${JSON.stringify(expect.value)}`));
    }
    case "same-record": {
      if (refusal) return null;
      const id = record(answer.body)?.id;
      if (!good || id === undefined) return unsettled(`answered ${status} without a record`);
      return same(id, kept[expect.kept].id) ? null : settled(`made a second record, ${id} after ${kept[expect.kept].id}`);
    }
    case "other-record": {
      const id = record(answer.body)?.id;
      return needsGood() ?? (id !== undefined && !same(id, kept[expect.kept].id) ? null : unsettled("the answer names no new record, so a duplicate could not be told apart"));
    }
    case "count": {
      const problem = needsGood();
      if (problem) return problem;
      const more = counted(step, answer, kept) - kept[expect.base];
      if (more === expect.plus) return null;
      const text = `${more} new record${more === 1 ? "" : "s"}, expected ${expect.plus}`;
      return more > expect.plus ? settled(text) : unsettled(text);
    }
    default:
      return unsettled(`unknown expectation ${expect.is}`);
  }
}

// ------------------------------------------------------------------ answers

function snakeKeys(value) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return value;
  return Object.fromEntries(Object.entries(value).map(([k, v]) => [k.replace(/([a-z0-9])([A-Z])/g, "$1_$2").toLowerCase(), v]));
}

// The record in an answer, whether bare or wrapped ({data: {...}}, {invoice: {...}}).
function record(body) {
  if (body === null || typeof body !== "object" || Array.isArray(body)) return undefined;
  if (body.id !== undefined) return snakeKeys(body);
  const inner = [body.data, ...Object.values(body)].find((v) => v && typeof v === "object" && !Array.isArray(v) && v.id !== undefined);
  return inner && snakeKeys(inner);
}

function rows(body) {
  if (Array.isArray(body)) return body.map(snakeKeys);
  if (body === null || typeof body !== "object") return [];
  const list = Array.isArray(body.data) ? body.data : Object.values(body).find(Array.isArray);
  return (list ?? (body.data && typeof body.data === "object" ? rows(body.data) : [])).map(snakeKeys);
}

const hasRow = (body, id) => rows(body).some((r) => same(r?.id, id));

function pick(step, answer, kept) {
  if (!step.pick) return record(answer.body);
  const list = rows(answer.body);
  return step.pick === "first" ? list[0] : list.find((r) => same(r?.id, render(step.pick, kept)));
}

function counted(step, answer, kept) {
  const only = Object.entries(render(step.only_rows ?? {}, kept));
  return rows(answer.body).filter((r) => only.every(([k, v]) => same(r?.[k], v))).length;
}

function isEmpty(body) {
  if (body === null || body === undefined || body === "") return true;
  if (typeof body !== "object") return false;
  const values = Array.isArray(body) ? body : Object.values(body);
  return values.length === 0 || (!Array.isArray(body) && "data" in body && isEmpty(body.data));
}

function differences(before, after) {
  return [...new Set([...Object.keys(before), ...Object.keys(after)])]
    .filter((k) => !TIMESTAMPS.includes(k) && JSON.stringify(before[k]) !== JSON.stringify(after[k]))
    .map((k) => `${k} ${JSON.stringify(before[k])} -> ${JSON.stringify(after[k])}`);
}

// Ids arrive as numbers in one place and strings in another.
const same = (a, b) => a !== undefined && b !== undefined && String(a) === String(b);

// ------------------------------------------------------------------ requests

function split(send) {
  const at = send.indexOf(" ");
  return [send.slice(0, at), send.slice(at + 1)];
}

// Replaces {{name.field}}. A string that is one placeholder keeps the value's own type.
function render(value, kept) {
  if (typeof value === "string") {
    const whole = /^\{\{([\w.]+)\}\}$/.exec(value);
    if (whole) return lookup(kept, whole[1]);
    return value.replace(/\{\{([\w.]+)\}\}/g, (_, name) => String(lookup(kept, name)));
  }
  if (Array.isArray(value)) return value.map((v) => render(v, kept));
  if (value !== null && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, render(v, kept)]));
  return value;
}

function lookup(kept, name) {
  const found = name.split(".").reduce((value, part) => value?.[part], kept);
  if (found === undefined) throw new Inconclusive(`an earlier answer has no ${name}`);
  return found;
}

async function send({ method, path, headers, json }, session) {
  const init = { method, headers: { Accept: "application/json", ...session, ...headers }, redirect: "manual", signal: AbortSignal.timeout(30_000) };
  if (json !== undefined) {
    init.headers["Content-Type"] = "application/json";
    init.body = JSON.stringify(json);
  }
  let response;
  try {
    response = await fetch(base + path, init);
  } catch (error) {
    throw new Inconclusive(`${method} ${path} got no answer: ${error.cause?.code ?? error.message}`);
  }
  const text = await response.text();
  let body = text;
  try {
    body = text === "" ? null : JSON.parse(text);
  } catch {}
  return { status: response.status, text, body, cookies: response.headers.getSetCookie() };
}

async function signIn(alias, login) {
  if (!sessions.has(alias)) sessions.set(alias, openSession(alias, login));
  return sessions.get(alias);
}

async function openSession(alias, login) {
  guardHost();
  if (actors.size === 0) {
    for (const actor of JSON.parse(readFileSync(process.env.PRUV_ACTORS ?? "pruv.actors.json", "utf8")).actors) actors.set(actor.alias, actor);
  }
  const actor = actors.get(alias);
  if (!actor) throw new Inconclusive(`the actors file has no ${alias}`);
  if (!login) throw new Inconclusive("the binding names no sign-in route");
  const answer = await send({ method: "POST", path: login.path, headers: {}, json: { ...login.fields, [login.identifier]: actor.identifier, [login.password]: actor.password } }, {});
  if (answer.status >= 400) throw new Inconclusive(`${alias} could not sign in: ${answer.status}`);
  const places = [answer.body, answer.body?.data].filter((p) => p && typeof p === "object");
  const token = places.flatMap((p) => TOKEN_NAMES.map((n) => p[n])).find((v) => typeof v === "string");
  if (token) return { Authorization: `Bearer ${token}` };
  if (answer.cookies.length) return { Cookie: answer.cookies.map((c) => c.split(";")[0]).join("; ") };
  throw new Inconclusive(`${alias} signed in, but the answer holds neither a token nor a cookie`);
}

// The checks create, change and delete records, so they stay on this machine unless told otherwise.
function guardHost() {
  if (!base) throw new Inconclusive("PRUV_BASE_URL is not set");
  const { hostname } = new URL(base);
  const local = ["localhost", "127.0.0.1", "[::1]"].includes(hostname) || hostname.endsWith(".localhost") || hostname.endsWith(".test");
  if (!local && process.env.PRUV_ALLOW_REMOTE !== "1") {
    throw new Inconclusive(`${hostname} is not a local host. These checks write data. Set PRUV_ALLOW_REMOTE=1 for a test environment you own`);
  }
}
