// Front door for the docs site. Everything is static assets; this script only
// sends old or alternate hostnames to the canonical https://fablex.dev with a
// permanent redirect, keeping the path and query string.
const CANONICAL_HOST = 'fablex.dev';

// The Worker's own workers.dev address (fable-ext.<account>.workers.dev) and
// www. Versioned preview hosts (<version>-fable-ext.<account>.workers.dev) are
// left alone so previews keep working if they are turned back on.
function shouldRedirect(host) {
  if (host === `www.${CANONICAL_HOST}`) return true;
  return /^fable-ext\.[a-z0-9-]+\.workers\.dev$/i.test(host);
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (shouldRedirect(url.hostname)) {
      url.hostname = CANONICAL_HOST;
      url.protocol = 'https:';
      url.port = '';
      return Response.redirect(url.toString(), 301);
    }
    return env.ASSETS.fetch(request);
  },
};
