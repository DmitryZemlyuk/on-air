// Cloudflare Worker: HTTPS/WSS front for the On Air server.
// Set the UPSTREAM variable (Settings -> Variables), e.g. http://your-server.example.com:8880
// (Workers can reach plain HTTP only on ports 80, 8080, 8880, 2052, 2082, 2086, 2095.)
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
