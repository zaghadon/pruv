// Shared by mutants.mjs and measure.mjs: scratch copies, databases, servers.
import { execFile, spawn } from "node:child_process";
import { existsSync, mkdirSync, openSync, rmSync, statfsSync, writeFileSync } from "node:fs";
import { userInfo } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { tmpdir } from "node:os";

export const here = dirname(fileURLToPath(import.meta.url));
export const bench = resolve(process.env.AUTHZ_BENCH ?? join(here, "../../authz-bench"));
export const work = resolve(process.env.PRUV_WORK ?? join(tmpdir(), "pruv-measure"));
export const pruv = join(here, "../target/release/pruv");
const exec = promisify(execFile);
mkdirSync(work, { recursive: true });

const pg = {
  PGHOST: process.env.PGHOST ?? "127.0.0.1", PGPORT: process.env.PGPORT ?? "5432",
  PGUSER: process.env.PGUSER ?? userInfo().username, PGPASSWORD: process.env.PGPASSWORD ?? "",
};
const MIN_FREE_GB = 2;
// The stock Laravel application that Lantern and Fieldwork are put on.
const SKELETON = "laravel/laravel:v13.11.0";

export async function sh(cwd, env, command, ...rest) {
  try {
    return await exec(command, rest, { cwd, env: { ...process.env, ...pg, ...env }, maxBuffer: 1 << 26 });
  } catch (error) {
    if (command === pruv && [1, 3].includes(error.code)) return error;
    throw new Error(`${command} ${rest.join(" ")} failed in ${cwd}\n${error.stdout ?? ""}${error.stderr ?? error.message}`);
  }
}

export const materialize = (app, variant, dir) => {
  rmSync(dir, { recursive: true, force: true });
  return sh(bench, {}, join(bench, "scripts/materialize.sh"), app, variant, dir);
};
// Copy-on-write where the file system has it, so ten copies cost little.
export const clone = (from, to) => (process.platform === "darwin" ? sh(work, {}, "cp", "-cR", from, to) : sh(work, {}, "cp", "-a", "--reflink=auto", from, to));

export const stacks = {
  "nextjs-prisma": {
    carry: ["node_modules", "src/generated"],
    async install(dir) {
      await sh(dir, {}, "pnpm", "install", "--frozen-lockfile", "--prefer-offline", "--silent");
      await sh(dir, { DATABASE_URL: "postgresql://unused" }, "pnpm", "prisma", "generate");
    },
    async start(dir, database, port) {
      const env = {
        DATABASE_URL: `postgresql://${pg.PGUSER}${pg.PGPASSWORD && `:${pg.PGPASSWORD}`}@${pg.PGHOST}:${pg.PGPORT}/${database}`,
        SEED_FILE: join(bench, "seed/seed.json"), NEXT_TELEMETRY_DISABLED: "1", PRISMA_HIDE_UPDATE_MESSAGE: "1",
      };
      await Promise.all([
        sh(dir, env, "pnpm", "build"),
        sh(dir, env, "pnpm", "prisma", "migrate", "deploy").then(() => sh(dir, env, "pnpm", "tsx", "prisma/seed.ts")),
      ]);
      const log = openSync(join(dir, "server.log"), "w");
      const server = spawn("node", ["node_modules/next/dist/bin/next", "start", "--hostname", "127.0.0.1", "--port", String(port)], {
        cwd: dir, env: { ...process.env, ...env }, stdio: ["ignore", log, log],
      });
      const url = `http://127.0.0.1:${port}`;
      try {
        await healthy(`${url}/api/health`);
      } catch (error) {
        server.kill();
        throw error;
      }
      return { env, args: ["--base-url", url], stop: () => server.kill() };
    },
  },
  "laravel-eloquent": {
    carry: ["vendor"],
    async install(dir) {
      await sh(dir, {}, "composer", "install", "--no-interaction", "--prefer-dist", "--quiet");
      await sh(dir, {}, "composer", "require", "--dev", "phpunit/phpunit", "--no-interaction", "--quiet");
    },
    async start(dir, database) {
      const env = {
        APP_KEY: "base64:cHJ1di1iZW5jaC10ZXN0LWtleS0wMDAwMDAwMDAwMDA=", LOG_CHANNEL: "stderr", BCRYPT_ROUNDS: "4", SESSION_DRIVER: "array", CACHE_STORE: "array",
        QUEUE_CONNECTION: "sync", DB_CONNECTION: "pgsql", DB_HOST: pg.PGHOST, DB_PORT: pg.PGPORT, DB_DATABASE: database,
        DB_USERNAME: pg.PGUSER, DB_PASSWORD: pg.PGPASSWORD, SEED_FILE: join(bench, "seed/seed.json"),
      };
      await sh(dir, env, "php", "artisan", "migrate", "--force");
      await sh(dir, env, "php", "artisan", "db:seed", "--force");
      return { env, args: [], stop() {} };
    },
  },
};

async function healthy(url) {
  for (let i = 0; i < 120; i += 1) {
    if (await fetch(url).then((r) => r.ok, () => false)) return;
    await new Promise((r) => setTimeout(r, 250));
  }
  throw new Error(`${url} did not become healthy`);
}

function freeGb() {
  const fs = statfsSync(work);
  return (fs.bavail * fs.bsize) / 1e9;
}

export function needDisk() {
  if (freeGb() < MIN_FREE_GB) throw new Error(`stopped: less than ${MIN_FREE_GB} GB of disk left`);
}

/** A fresh Laravel application with Sanctum, installed once and cloned for every run. */
export async function skeleton() {
  const dir = join(work, "laravel-skeleton");
  if (!existsSync(join(dir, ".ready"))) {
    needDisk();
    rmSync(dir, { recursive: true, force: true });
    await sh(work, {}, "composer", "create-project", SKELETON, dir, "--no-interaction", "--prefer-dist", "--no-scripts", "--quiet");
    await sh(dir, {}, "composer", "require", "laravel/sanctum:^4.0", "--no-interaction", "--no-scripts", "--quiet");
    writeFileSync(join(dir, ".ready"), "");
  }
  return dir;
}

/** Installs the dependencies of an authz-bench app once. Every copy is cloned from here. */
export async function base(app) {
  if (!existsSync(join(bench, "labels.yaml"))) throw new Error(`no authz-bench at ${bench}. Set AUTHZ_BENCH to its folder, or run \`node bench/mutants.mjs lantern\`, which does not need it`);
  const dir = join(work, `${app}-base`);
  if (!existsSync(join(dir, ".ready"))) {
    needDisk();
    await materialize(app, "fixed", dir);
    await stacks[app].install(dir);
    writeFileSync(join(dir, ".ready"), "");
  }
  return dir;
}

export async function carry(app, dir) {
  for (const path of stacks[app].carry) await clone(join(work, `${app}-base`, path), join(dir, path));
}

/** Runs `use` with a fresh database that is dropped afterwards. */
export async function withDatabase(name, use) {
  const database = name.replace(/\W/g, "_");
  await sh(work, {}, "dropdb", "--if-exists", database);
  await sh(work, {}, "createdb", database);
  try {
    return await use(database);
  } finally {
    await sh(work, {}, "dropdb", "--if-exists", "--force", database);
  }
}
