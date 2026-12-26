// Builds the Rust addon (native/) for this platform and writes it to prebuilt/<platform>/vali.node.
//   node scripts/build-native.mjs [--release]
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, rmSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "..", "..", "..", "..");
const release = process.argv.includes("--release");
execFileSync("cargo", ["build", "-p", "vali-node", ...(release ? ["--release"] : [])], { cwd: root, stdio: "inherit" });
const lib = { darwin: "libvali_node.dylib", win32: "vali_node.dll" }[process.platform] ?? "libvali_node.so";
const folder = join(here, "..", "prebuilt", `${process.platform}-${process.arch}`);
const target = join(folder, "vali.node");
mkdirSync(folder, { recursive: true });
// macOS stops a process that opens a signed library with changed contents, so the file is a new one each time.
rmSync(target, { force: true });
copyFileSync(join(process.env.CARGO_TARGET_DIR ?? join(root, "target"), release ? "release" : "debug", lib), target);
console.log(`wrote ${target}`);
