#!/usr/bin/env node
import { native } from "./native.js";

const ran = native.run("vali", process.argv.slice(2));
process.stdout.write(ran.stdout);
process.stderr.write(ran.stderr);
process.exitCode = ran.code;
