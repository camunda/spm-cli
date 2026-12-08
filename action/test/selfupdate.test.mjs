// The update notice (src/selfupdate.rs) against the npm distribution: the
// release asset it names comes from the same rule as `assetName`, for every
// release target, and the npm launcher makes it suggest the npm update.
import assert from "node:assert/strict";
import { chmodSync, copyFileSync, mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { TARGETS, assetName } from "../../npm/targets.mjs";
import { resolveTarget } from "../lib/setup.mjs";
import { REPO_ROOT, git, makeRepo, run, spmBin, tempDir } from "./helpers.mjs";

/// A release repo tagged far ahead of any real version.
function releaseRepo(dir) {
  const url = makeRepo(join(dir, "releases"), { "README.md": "spm\n" });
  git(join(dir, "releases"), "tag", "v99.0.0");
  return url;
}

/// The environment of a checking run (`spm outdated`, which fails outside a
/// project but still checks): a hermetic release repo and SPM_HOME, and a
/// wait for the check no test reaches.
function checkingEnv(dir, extra = {}) {
  const env = {
    ...process.env,
    SPM_HOME: join(dir, "home"),
    SPM_TEST_RELEASE_REPO: releaseRepo(dir),
    SPM_TEST_CHECK_WAIT: "600",
    ...extra,
  };
  for (const k of ["CI", "SPM_NO_UPDATE_CHECK", "SPM_INSTALL_CHANNEL", "SPM_POLICY"]) if (!(k in extra)) delete env[k];
  return env;
}

test("the notice names each target's release asset as assetName does", (t) => {
  const dir = tempDir(t);
  const env = checkingEnv(dir);
  for (const target of TARGETS) {
    const r = run(spmBin(), ["outdated"], { cwd: dir, env: { ...env, SPM_TEST_TARGET: target.rustTarget }, allowFail: true });
    assert.ok(
      r.stderr.includes(`--pattern ${assetName(target)}\n`),
      `${target.rustTarget}: ${r.stderr}`,
    );
  }
});

test("the npm launcher makes the notice suggest the npm update", (t) => {
  const dir = tempDir(t);
  const host = resolveTarget(process.platform, process.arch);
  const modules = join(dir, "node_modules", "@camunda8");
  const launcher = join(modules, "spm", "bin", "spm.js");
  const binary = join(modules, `spm-${host.os}-${host.cpu}`, "bin", host.exe);
  for (const [from, to] of [[join(REPO_ROOT, "npm", "launcher", "spm.js"), launcher], [spmBin(), binary]]) {
    mkdirSync(dirname(to), { recursive: true });
    copyFileSync(from, to);
  }
  chmodSync(binary, 0o755);
  const r = run(process.execPath, [launcher, "outdated"], { cwd: dir, env: checkingEnv(dir), allowFail: true });
  assert.match(r.stderr, /Update with:\n {2}npm i -g @camunda8\/spm@latest\n/);
});
