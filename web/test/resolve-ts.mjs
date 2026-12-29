// why: the app imports its modules without file extensions, which the bundler resolves but Node does not;
// this lets the tests load the app's own TypeScript sources unchanged
import { existsSync, readFileSync } from "node:fs";
import { createRequire, registerHooks } from "node:module";
import { fileURLToPath } from "node:url";

const CANDIDATES = [".ts", ".tsx", "/index.ts"];
const require = createRequire(import.meta.url);

let transformTsx = null;

/** Turns a component file into plain JavaScript with the transform the bundler itself uses. */
function compileTsx(url) {
  if (transformTsx === null) {
    // why: Node removes types but does not understand JSX; loaded on first use so tests of plain modules pay nothing
    transformTsx = require("rolldown/experimental").transformSync;
  }
  const filename = fileURLToPath(url);
  const out = transformTsx(filename, readFileSync(filename, "utf8"), {
    lang: "tsx",
    jsx: { runtime: "automatic" },
    sourcemap: false,
  });
  if (out.errors.length > 0) {
    throw new Error(`Could not compile ${filename}: ${out.errors[0].message}`);
  }
  return out.code;
}

registerHooks({
  resolve(specifier, context, nextResolve) {
    const relative = specifier.startsWith("./") || specifier.startsWith("../");
    if (relative && context.parentURL?.startsWith("file:")) {
      const queryAt = specifier.indexOf("?");
      const path = queryAt === -1 ? specifier : specifier.slice(0, queryAt);
      const query = queryAt === -1 ? "" : specifier.slice(queryAt);
      const target = new URL(path, context.parentURL);
      if (!existsSync(fileURLToPath(target))) {
        for (const suffix of CANDIDATES) {
          const candidate = new URL(`${path}${suffix}`, context.parentURL);
          if (existsSync(fileURLToPath(candidate))) {
            return nextResolve(`${candidate.href}${query}`, context);
          }
        }
      }
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    const path = url.split("?")[0];
    if (path.endsWith(".tsx")) {
      return { format: "module", source: compileTsx(path), shortCircuit: true };
    }
    if (path.endsWith(".css")) {
      // why: components import their stylesheets for the bundler; a test has nothing to style
      return { format: "module", source: "", shortCircuit: true };
    }
    return nextLoad(url, context);
  },
});
