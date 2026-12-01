// BrowserSync configuration for the site-preview flake package.
const { mkdirSync, readFileSync, renameSync, rmSync } = require("node:fs");
const { join } = require("node:path");
const { spawnSync } = require("node:child_process");

const next = join(process.env.SEKKA_PREVIEW_DIR, "next");
const current = join(process.env.SEKKA_PREVIEW_DIR, "public");
let policy;

function render() {
  rmSync(next, { recursive: true, force: true });
  const { status } = spawnSync(process.env.SEKKA_SITE_RENDER, [
    "--repo", ".", "--out", next, "--drafts",
    "--revision", "local-preview", "--date", new Date().toISOString().slice(0, 10),
  ], { stdio: "inherit" });
  if (status !== 0) return false;

  // A failed save leaves the last valid tree in place. A successful save
  // replaces it entirely, including the URLs of removed or renamed posts.
  const headers = readFileSync(join(next, "_headers"), "utf8");
  policy = headers.match(/^  Content-Security-Policy: (.+)$/m)[1];
  rmSync(current, { recursive: true, force: true });
  renameSync(next, current);
  return true;
}

mkdirSync(current);
render();

module.exports = {
  listen: "127.0.0.1",
  port: Number(process.env.PORT || 8787),
  open: false,
  online: false,
  ui: false,
  notify: false,
  ghostMode: false,
  server: {
    baseDir: current,
    serveStaticOptions: {
      setHeaders(response) {
        response.setHeader("Cache-Control", "no-store");
        if (policy) response.setHeader("Content-Security-Policy", policy);
      },
    },
  },
  // A same-origin client script works under the published site's CSP.
  snippetOptions: {
    rule: {
      match: /<\/body>/i,
      fn: (_, tag) => '<script src="/browser-sync/browser-sync-client.js"></script>' + tag,
    },
  },
  files: [{
    match: "site/posts/*.md",
    fn() {
      if (render()) this.reload();
    },
  }],
};
