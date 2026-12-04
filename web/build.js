// Bundles A2UI's renderer into the script `bdi web` serves. The script goes
// to browsers and into the crate without node_modules, so it opens with the
// licence of every package it bundles.
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const outfile = "../src/view/draw/html/surface.js";
const work = mkdtempSync(join(tmpdir(), "surface-"));
const metafile = join(work, "meta.json");

const built = Bun.spawnSync(
  ["bun", "build", "src/surface.js", "--target", "browser", "--production", "--outfile", outfile, `--metafile=${metafile}`],
  { stdout: "inherit", stderr: "inherit" },
);
if (!built.success) process.exit(built.exitCode ?? 1);

const { inputs } = JSON.parse(readFileSync(metafile, "utf8"));
rmSync(work, { recursive: true });

const bundled = [
  ...new Set(Object.keys(inputs).flatMap((input) => input.match(/^(.*node_modules\/(?:@[^/]+\/)?[^/]+)\//)?.[1] ?? [])),
];

const notice = (dir) => {
  const { name, version, license } = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
  const licences = readdirSync(dir)
    .filter((file) => /^(licen[cs]e|notice|copying)/i.test(file))
    .sort()
    .map((file) => readFileSync(join(dir, file), "utf8").trim());
  if (licences.length === 0) throw new Error(`${name} has no licence file to ship with the script.`);
  return { name, text: [`${name} ${version} (${license})`, ...licences].join("\n\n") };
};

const notices = bundled
  .map(notice)
  .sort((a, b) => (a.name < b.name ? -1 : 1))
  .map(({ text }) => text)
  .join("\n\n----------------------------------------\n\n");
if (notices.includes("*/")) throw new Error("A licence would end the comment that carries it.");

writeFileSync(
  outfile,
  `/*! The packages this script bundles, and their licences.\n\n${notices}\n*/\n${readFileSync(outfile, "utf8")}`,
);
