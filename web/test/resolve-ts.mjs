// why: the app imports its modules without file extensions, which the bundler resolves but Node does not;
// this lets the tests load the app's own TypeScript sources unchanged
import { existsSync } from "node:fs";
import { registerHooks } from "node:module";
import { fileURLToPath } from "node:url";

const CANDIDATES = [".ts", ".tsx", "/index.ts"];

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
});
