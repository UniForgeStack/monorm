#!/usr/bin/env node
import { native, TOOL } from "./native.js";

const ran = native.run(TOOL, process.argv.slice(2));
process.stdout.write(ran.stdout);
process.stderr.write(ran.stderr);
process.exitCode = ran.code;
