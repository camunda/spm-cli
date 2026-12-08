// The distribution matrix: rust target -> npm (os, cpu), binary filename and
// GitHub Release asset name. `os`/`cpu` must match Node's process.platform /
// process.arch so npm installs exactly the right optional dependency and the
// launcher can resolve it.
//
// targets.json is the single source of truth for every consumer of the release
// binaries: the npm packages (npm/build.mjs), the GitHub Action
// (action/lib/setup.mjs, action/stage-release.mjs) and the binary's update
// notice (src/selfupdate.rs embeds the file). action/test/release.test.mjs fails
// if release.yml's build matrix or asset naming drifts from it, and
// action/test/selfupdate.test.mjs if the notice names an asset otherwise.
import { readFileSync } from "node:fs";

export const TARGETS = JSON.parse(readFileSync(new URL("./targets.json", import.meta.url), "utf8"));

/// The GitHub Release asset name of a target's binary (`spm-<target>[.exe]`).
export function assetName(t) {
  return t.asset;
}
