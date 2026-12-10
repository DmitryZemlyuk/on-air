// Cloudflare Worker: HTTPS/WSS front for the On Air server.
// Set the UPSTREAM variable (Settings -> Variables), e.g. http://clockweather-srv.dynv6.net:8080
export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (url.pathname === '/robots.txt') {
      return new Response('User-agent: *\nDisallow: /\n', { headers: { 'Content-Type': 'text/plain' } });
    }
    if (!url.pathname.startsWith('/api/') && url.pathname !== '/ingest' && url.pathname !== '/health') {
      return new Response('Not found', { status: 404 });
    }
    const upstream = new URL(url.pathname + url.search, env.UPSTREAM);
    // WebSocket upgrades (the Windows app) and plain requests are both passed through as-is
    return fetch(new Request(upstream, request));
  },
};
