#!/usr/bin/env node
// `cargo update` with the 7-day minimum release age from CLAUDE.md
// ("Dependencies"). Cargo has no stable age gate (`-Z min-publish-age` is
// nightly-only), so this runs a normal `cargo update`, looks up every crate
// version it moved to on crates.io, and holds each one younger than 7 days
// back at the newest version on its semver line that is old enough, never
// below the version the lockfile had before. It repeats until nothing young
// is left, because holding one crate back can change what the others resolve
// to.
//
// Some young crates cannot be held back at all. Cargo re-selects a yanked
// version only while it is still locked, so once `cargo update` has moved
// past a yanked serde 1.0.229 (whose serde_core and serde_derive pin it
// exactly), no `--precise` brings it back. For those the script starts over
// from the original Cargo.lock and updates every other crate with
// `cargo update -p`, which leaves the stuck ones locked where they were.
//
// Last, it drops duplicates the update added. `cargo update` gives a wide
// requirement the newest version even when a locked one satisfies it too:
// walkdir's windows-sys `>=0.60, <0.102` brings in 0.101 beside the 0.61
// everything else uses, on every run. Cargo is asked to use the locked
// version instead, and refuses when a dependent really needs the new one.
//
// Fails closed: if a lookup fails, a young crate can be neither held back nor
// left locked, or the update brings in a package from outside crates.io (git,
// another registry: nothing to date it by), the original Cargo.lock is
// restored and the script exits non-zero.
//
// Usage: node scripts/cargo-cooldown.js [--days N]
// No npm dependencies: pure Node.js (18+ for fetch).

const fs = require('fs');
const path = require('path');
const { execFileSync } = require('child_process');

const DAYS = Number(process.argv[process.argv.indexOf('--days') + 1]) || 7;
const ROOT = path.resolve(__dirname, '..');
const LOCK = path.join(ROOT, 'Cargo.lock');
const UA = 'dirsync-make-update (https://github.com/AEAD1337/dirsync)';
const MAX_ROUNDS = 5;

// The exact source ids Cargo writes for crates.io (the git index id, which
// Cargo also records for the sparse protocol, and the sparse id itself).
// Compared whole: a substring test would take `git+https://evil.example/crates.io`
// or `registry+https://crates.io.evil.example/` for crates.io.
const CRATES_IO = new Set([
  'registry+https://github.com/rust-lang/crates.io-index',
  'sparse+https://index.crates.io/',
]);

// versions: name -> Set(version) for crates.io packages, the only ones whose
// age can be looked up. foreign: "name@version (source)" for every package
// from anywhere else (git, another registry), which no age gate covers.
function readLock(text) {
  const versions = new Map();
  const foreign = new Set();
  for (const block of text.split('[[package]]').slice(1)) {
    const name = /^name = "([^"]+)"/m.exec(block);
    const version = /^version = "([^"]+)"/m.exec(block);
    const source = /^source = "([^"]+)"/m.exec(block);
    // No source: a workspace member, built from this repository.
    if (!name || !version || !source) continue;
    if (!CRATES_IO.has(source[1])) {
      foreign.add(`${name[1]}@${version[1]} (${source[1]})`);
      continue;
    }
    if (!versions.has(name[1])) versions.set(name[1], new Set());
    versions.get(name[1]).add(version[1]);
  }
  return { versions, foreign };
}

function numeric(v) {
  return v.split(/[.+-]/).map((p) => (/^\d+$/.test(p) ? Number(p) : -1));
}

function compare(a, b) {
  const x = numeric(a);
  const y = numeric(b);
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    const d = (x[i] ?? 0) - (y[i] ?? 0);
    if (d !== 0) return d;
  }
  return 0;
}

// Versions present now that were not in the original lockfile.
function moved(before, now) {
  const out = [];
  for (const [name, versions] of now) {
    for (const v of versions) {
      if (!before.get(name)?.has(v)) out.push({ name, version: v });
    }
  }
  return out;
}

// Versions the update added beside one that was locked before and still is,
// each with that locked version (the newest, if there are several) as the
// one to use instead. An upgrade is not an addition: cargo locks one version
// per semver line, so a version whose line was locked before replaced that
// one, whatever other lines the crate has beside it.
function duplicates(before, now) {
  const out = [];
  for (const { name, version } of moved(before, now)) {
    if ([...(before.get(name) ?? [])].some((v) => sameLine(v, version))) continue;
    const target = [...now.get(name)].filter((v) => before.get(name)?.has(v)).sort(compare).pop();
    if (target) out.push({ name, version, target });
  }
  return out;
}

// Drops each duplicate that cargo can replace with the version already
// locked. `io` is the lockfile and the cargo command: read(), write(text)
// and cargo(args), which throws when cargo fails. One duplicate can require
// another (windows-sys 0.101 pins windows-link 0.101), so a refused one is
// tried again after every pass that dropped something.
function dropDuplicates(before, io) {
  for (let dropped = true; dropped; ) {
    dropped = false;
    const kept = [];
    for (const { name, version, target } of duplicates(before, readLock(io.read()).versions)) {
      const text = io.read();
      const locked = readLock(text).versions;
      // Already gone together with one dropped earlier in this pass.
      if (!locked.get(name)?.has(version)) continue;
      try {
        io.cargo(['update', '-p', `${name}@${version}`, '--precise', target]);
      } catch {
        kept.push(`${name} ${version} stays beside ${target}: cargo could not use ${target} for every dependent`);
        continue;
      }
      // The ages were checked before this step, so it may only remove versions.
      if (moved(locked, readLock(io.read()).versions).length > 0) {
        io.write(text);
        kept.push(`${name} ${version} stays beside ${target}: dropping it would change other crates`);
        continue;
      }
      dropped = true;
      console.log(`  drop  ${name} ${version} (${target} is already locked and satisfies every dependent)`);
    }
    if (!dropped) for (const k of kept) console.log(`  both  ${k}`);
  }
}

// Every published version of a crate with its publish date and yank state,
// for choosing a version to hold a young one at.
async function crateVersions(name) {
  const base = `https://crates.io/api/v1/crates/${encodeURIComponent(name)}/versions`;
  const out = [];
  for (let query = '?per_page=100'; query; ) {
    const res = await fetch(base + query, { headers: { 'User-Agent': UA } });
    if (!res.ok) throw new Error(`${base + query}: HTTP ${res.status}`);
    const body = await res.json();
    for (const v of body.versions) {
      out.push({ num: v.num, published: new Date(v.created_at), yanked: v.yanked });
    }
    query = body.meta?.next_page ?? null;
  }
  return out;
}

// Same semver-compatible line: what a `^` requirement that accepts one
// accepts the other (same major, or same minor under 0.x, or same patch
// under 0.0.x).
function sameLine(a, b) {
  const [x, y] = [numeric(a), numeric(b)];
  if (x[0] !== y[0]) return false;
  if (x[0] > 0) return true;
  if (x[1] !== y[1]) return false;
  return x[1] > 0 || x[2] === y[2];
}

// The version to hold a young crate version at: the newest one that is old
// enough (published at or before `cutoff`), not yanked, not a pre-release,
// older than the young one but on its semver line, and never older than
// `previous`, the version the lockfile had (undefined for a crate new to
// it). Null when there is none.
function holdTarget(versions, young, previous, cutoff) {
  const candidates = versions
    .filter((v) => !v.yanked && !v.num.split('+')[0].includes('-'))
    .filter((v) => v.published.getTime() <= cutoff)
    .filter((v) => compare(v.num, young) < 0 && sameLine(v.num, young))
    .filter((v) => !previous || compare(v.num, previous) >= 0)
    .map((v) => v.num)
    .sort(compare);
  return candidates.pop() ?? null;
}

async function publishedAt(name, version) {
  const url = `https://crates.io/api/v1/crates/${encodeURIComponent(name)}/${encodeURIComponent(version)}`;
  const res = await fetch(url, { headers: { 'User-Agent': UA } });
  if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
  const body = await res.json();
  return new Date(body.version.created_at);
}

function cargo(args, stdio = 'inherit') {
  console.log(`>> cargo ${args.join(' ')}`);
  execFileSync('cargo', args, { cwd: ROOT, stdio });
}

async function main() {
  const original = fs.readFileSync(LOCK, 'utf8');
  const { versions: before, foreign: foreignBefore } = readLock(original);
  const restore = (why) => {
    fs.writeFileSync(LOCK, original);
    console.error(`cargo-cooldown: ${why}\nCargo.lock restored to its state before the update.`);
    process.exit(1);
  };

  const ages = new Map(); // "name@version" -> Date
  const versionLists = new Map(); // name -> crateVersions(name)
  const cutoff = Date.now() - DAYS * 86400 * 1000;

  // One update from the original lockfile with every crate named in `keep`
  // left at its locked versions, then rounds of holding young versions back.
  // Returns null once nothing young is left, otherwise the young crates of a
  // round that could hold nothing back.
  async function updateKeeping(keep) {
    fs.writeFileSync(LOCK, original);
    if (keep.size === 0) {
      cargo(['update']);
    } else {
      // `cargo update -p` unlocks only the packages it names; every other one
      // stays at its locked version, a yanked one included.
      const specs = [];
      for (const [name, versions] of before) {
        if (keep.has(name)) continue;
        for (const v of versions) specs.push('-p', `${name}@${v}`);
      }
      cargo(['update', ...specs]);
    }

    // A package from anywhere but crates.io has no publish date to check, so
    // the cooldown cannot vouch for it: fail closed instead of letting it by.
    const newForeign = [...readLock(fs.readFileSync(LOCK, 'utf8')).foreign].filter((f) => !foreignBefore.has(f));
    if (newForeign.length > 0) {
      restore(`the update brought in packages from outside crates.io, which the cooldown cannot date: ${newForeign.join(', ')}`);
    }

    for (let round = 1; round <= MAX_ROUNDS; round++) {
      const changes = moved(before, readLock(fs.readFileSync(LOCK, 'utf8')).versions);
      const young = [];
      for (const c of changes) {
        const key = `${c.name}@${c.version}`;
        if (!ages.has(key)) {
          try {
            ages.set(key, await publishedAt(c.name, c.version));
          } catch (e) {
            restore(`could not date ${key} (${e.message})`);
          }
        }
        if (ages.get(key).getTime() > cutoff) young.push(c);
      }
      if (young.length === 0) {
        dropDuplicates(before, {
          read: () => fs.readFileSync(LOCK, 'utf8'),
          write: (text) => fs.writeFileSync(LOCK, text),
          // Piped: a refusal is an expected answer here, not an error to show.
          cargo: (args) => cargo(args, 'pipe'),
        });
        const kept = moved(before, readLock(fs.readFileSync(LOCK, 'utf8')).versions);
        for (const c of kept) {
          console.log(`  ok    ${c.name} ${c.version} (published ${ages.get(`${c.name}@${c.version}`).toISOString().slice(0, 10)})`);
        }
        console.log(`cargo-cooldown: ${kept.length} crate version(s) updated, all at least ${DAYS} days old.`);
        return null;
      }
      // A young crate may be impossible to hold on its own while another young
      // crate needs it: a new windows-sys 0.101.0 pins windows-link 0.101.0
      // exactly, and holding windows-link first fails. Holding windows-sys
      // drops that windows-link with it. So a crate that cannot be held (or has
      // no older version, being new to the lockfile) is retried next round,
      // after the others' holds; only a round that holds nothing at all stops.
      const stuck = [];
      let held = 0;
      for (const c of young) {
        // An earlier hold in this round can already have moved this crate:
        // jiff pins jiff-static exactly, so holding jiff back takes jiff-static
        // with it. `cargo update -p` would then name a version that is gone;
        // the next round re-checks whatever the crate resolved to instead.
        if (!readLock(fs.readFileSync(LOCK, 'utf8')).versions.get(c.name)?.has(c.version)) continue;
        const published = ages.get(`${c.name}@${c.version}`);
        const eligible = new Date(published.getTime() + DAYS * 86400 * 1000).toISOString().slice(0, 10);
        // The newest version the lockfile had before that is older than this one.
        const previous = [...(before.get(c.name) ?? [])].filter((v) => compare(v, c.version) < 0).sort(compare).pop();
        // Held at the newest version that is old enough, which can be newer
        // than `previous` (cc 1.15.0 a day old, 1.14.0 a week: 1.14.0, not
        // the 1.13.0 the lockfile had) and gives a crate new to the lockfile
        // a version to hold at at all. `previous` remains the fallback.
        if (!versionLists.has(c.name)) {
          try {
            versionLists.set(c.name, await crateVersions(c.name));
          } catch (e) {
            restore(`could not list the versions of ${c.name} (${e.message})`);
          }
        }
        const target = holdTarget(versionLists.get(c.name), c.version, previous, cutoff) ?? previous;
        if (!target) {
          stuck.push({ name: c.name, why: `${c.name} ${c.version} is younger than ${DAYS} days (eligible ${eligible}) and is new to the lockfile, with no older version on its line that is at least ${DAYS} days old` });
          continue;
        }
        try {
          cargo(['update', '-p', `${c.name}@${c.version}`, '--precise', target]);
        } catch {
          stuck.push({ name: c.name, previous, eligible, why: `cargo could not hold ${c.name} back at ${target}; a dependent may require ${c.version}, or ${target} was yanked` });
          continue;
        }
        held += 1;
        console.log(`  hold  ${c.name} ${c.version} -> ${target} (published ${published.toISOString().slice(0, 10)}, eligible ${eligible})`);
      }
      if (stuck.length > 0 && held === 0) return stuck;
    }
    restore(`still finding young versions after ${MAX_ROUNDS} rounds`);
  }

  // Crates that could not be held back are left locked on the next attempt.
  // The set only grows, so this ends: either an attempt leaves nothing young,
  // or one is stuck on nothing that a further keep could fix.
  const keep = new Set();
  for (;;) {
    const stuck = await updateKeeping(keep);
    if (!stuck) break;
    const fresh = stuck.filter((s) => s.previous && !keep.has(s.name));
    if (fresh.length === 0) restore(stuck.map((s) => s.why).join('; '));
    for (const s of fresh) {
      keep.add(s.name);
      console.log(`  keep  ${s.name} at its locked version (cargo cannot hold it back at ${s.previous}; newer eligible ${s.eligible}), starting over`);
    }
  }
  if (keep.size > 0) {
    console.log(`cargo-cooldown: left locked, not updated: ${[...keep].join(', ')}.`);
  }
}

if (require.main === module) {
  main().catch((e) => {
    console.error(e);
    process.exit(1);
  });
} else {
  module.exports = { readLock, holdTarget, duplicates, dropDuplicates };
}
