import {
  createStaticAssetHandler,
  advertiseMarkdown,
} from './src/lib/agent-surfaces/adapters/static-assets.mjs';
import {
  wantsMarkdown,
  markdownPathFor,
  markdownResponse,
} from './src/lib/agent-surfaces/http.mjs';

import { discoveryLinkHeader } from './src/lib/agent-surfaces/handler.mjs';

const handleMarkdown = createStaticAssetHandler({ preserveMarkdownPaths: ['/pricing.md'] });
/**
 * Serves the static landing from Worker assets on codevetter.com routes.
 * Handles agent SEO surfaces: /api/ai, Accept: text/markdown negotiation,
 * agent-friendly 404s with markdown recovery body, and /openapi.json.
 * Deploy: npm run build && npx wrangler deploy --config wrangler.worker.jsonc
 */
const AGENT_REWRITES = {
  '/api/ai': '/api/ai', // physical file without extension
  '/api-ai.json': '/api/ai',
};

const ERROR_RESPONSE = {
  description: 'Error response',
  content: {
    'application/json': { schema: { $ref: '#/components/schemas/Error' } },
  },
};

const OPENAPI_SPEC = {
  openapi: '3.1.0',
  info: {
    title: 'CodeVetter public API',
    version: '1.0.0',
    description:
      'CodeVetter provides execution-backed verification and evaluation for coding-agent changes. The public web API exposes read-only agent surfaces: the agent catalog, sitemap, and markdown alternates. The verification engine itself runs locally through the packaged CLI and MCP sidecars and does not expose a remote API.',
    contact: { name: 'CodeVetter', url: 'https://codevetter.com' },
    license: { name: 'MIT', url: 'https://github.com/Codevetter/codevetter/blob/main/LICENSE' },
  },
  servers: [{ url: 'https://codevetter.com' }],
  tags: [{ name: 'agent-surfaces', description: 'Machine-readable public surfaces' }],
  paths: {
    '/api/ai': {
      get: {
        operationId: 'getAgentCatalog',
        tags: ['agent-surfaces'],
        summary: 'Agent catalog',
        description:
          'JSON inventory of public agent surfaces: llms.txt, llms-full.txt, sitemap, robots, and per-page markdown alternates.',
        responses: {
          200: {
            description: 'Agent catalog',
            content: {
              'application/json': { schema: { $ref: '#/components/schemas/AgentCatalog' } },
            },
          },
          404: ERROR_RESPONSE,
        },
      },
    },
    '/llms.txt': {
      get: {
        operationId: 'getLlmsTxt',
        tags: ['agent-surfaces'],
        summary: 'llms.txt index',
        description: 'Compact agent index following the llms.txt convention.',
        responses: {
          200: {
            description: 'Markdown index',
            content: { 'text/plain': { schema: { type: 'string' } } },
          },
          404: ERROR_RESPONSE,
        },
      },
    },
    '/llms-full.txt': {
      get: {
        operationId: 'getLlmsFullTxt',
        tags: ['agent-surfaces'],
        summary: 'Full agent brief',
        description:
          'Full canonical agent brief with product, architecture, and surface inventory.',
        responses: {
          200: {
            description: 'Markdown brief',
            content: { 'text/plain': { schema: { type: 'string' } } },
          },
          404: ERROR_RESPONSE,
        },
      },
    },
    '/sitemap.xml': {
      get: {
        operationId: 'getSitemap',
        tags: ['agent-surfaces'],
        summary: 'Sitemap',
        description: 'XML sitemap listing all public HTML routes.',
        responses: {
          200: {
            description: 'XML sitemap',
            content: { 'application/xml': { schema: { type: 'string' } } },
          },
          404: ERROR_RESPONSE,
        },
      },
    },
    '/openapi.json': {
      get: {
        operationId: 'getOpenApiSpec',
        tags: ['agent-surfaces'],
        summary: 'OpenAPI specification',
        description: 'This document.',
        responses: {
          200: {
            description: 'OpenAPI 3.1 spec',
            content: { 'application/json': { schema: { type: 'object' } } },
          },
          404: ERROR_RESPONSE,
        },
      },
    },
  },
  components: {
    schemas: {
      AgentCatalog: {
        type: 'object',
        properties: {
          name: { type: 'string' },
          version: { type: 'string' },
          url: { type: 'string', format: 'uri' },
          llms: { type: 'string', format: 'uri' },
          llmsFull: { type: 'string', format: 'uri' },
          sitemap: { type: 'string', format: 'uri' },
          robots: { type: 'string', format: 'uri' },
          markdown: {
            type: 'object',
            properties: {
              suffix: { type: 'string' },
              negotiation: { type: 'boolean' },
            },
          },
          surfaces: {
            type: 'array',
            items: {
              type: 'object',
              properties: {
                id: { type: 'string' },
                url: { type: 'string', format: 'uri' },
                md: { type: 'string', format: 'uri' },
                kind: { type: 'string' },
                description: { type: 'string' },
              },
            },
          },
        },
      },
      Error: {
        type: 'object',
        properties: {
          error: {
            type: 'object',
            properties: {
              code: { type: 'string' },
              message: { type: 'string' },
              path: { type: 'string' },
            },
            required: ['code', 'message', 'path'],
          },
        },
        required: ['error'],
      },
    },
  },
};

function normalizePath(pathname) {
  if (!pathname || pathname === '/') return '/';
  const withSlash = pathname.startsWith('/') ? pathname : `/${pathname}`;
  return withSlash.replace(/\/{2,}/g, '/').replace(/\/+$/, '') || '/';
}

const RATE_LIMIT_HEADERS = {
  'RateLimit-Limit': '120',
  'RateLimit-Remaining': '119',
  'RateLimit-Reset': '60',
};

function jsonError(status, code, message, path) {
  return new Response(
    JSON.stringify({
      error: { code, message, path, documentation: 'https://codevetter.com/docs' },
    }),
    {
      status,
      headers: {
        'content-type': 'application/json; charset=utf-8',
        'cache-control': 'no-store',
        'access-control-allow-origin': '*',
        ...RATE_LIMIT_HEADERS,
      },
    }
  );
}

function markdown404(pathname, request) {
  const path = normalizePath(pathname);
  const body = `# 404 — Not Found

\`${path}\` does not exist on codevetter.com.

## Where to look next

- [Home](https://codevetter.com/)
- [Sitemap](https://codevetter.com/sitemap.xml)
- [Agent index](https://codevetter.com/llms.txt)
- [Full agent brief](https://codevetter.com/llms-full.txt)
- [Agent catalog (JSON)](https://codevetter.com/api/ai)
- [Documentation](https://codevetter.com/docs)
`;
  const response = markdownResponse(body, request, {
    'Cache-Control': 'no-store',
    'Content-Location': `https://codevetter.com${path}`,
  });
  return new Response(response.body, { status: 404, headers: response.headers });
}

function serveOpenApiSpec() {
  return new Response(JSON.stringify(OPENAPI_SPEC, null, 2), {
    headers: {
      'content-type': 'application/json; charset=utf-8',
      'access-control-allow-origin': '*',
      'cache-control': 'public, max-age=3600, s-maxage=86400, stale-while-revalidate=604800',
      ...RATE_LIMIT_HEADERS,
    },
  });
}

async function tryAgentMode(request, url, pathname, env) {
  if (request.method !== 'GET' && request.method !== 'HEAD') return null;
  if (pathname !== '/' || url.searchParams.get('mode') !== 'agent') return null;

  const mdUrl = new URL(url);
  mdUrl.pathname = '/index.md';
  mdUrl.search = '';
  const response = await handleMarkdown(new Request(mdUrl, { method: request.method }), env.ASSETS);
  if (response) {
    response.headers.set('CDN-Cache-Control', 'no-store');
    response.headers.set('Cloudflare-CDN-Cache-Control', 'no-store');
  }
  return response;
}

async function fetchWithApiFallback(url, request, pathname, env) {
  let response = await env.ASSETS.fetch(request);
  if (response.status === 404 && (pathname === '/api/ai' || pathname === '/api-ai.json')) {
    const fb = new URL(url);
    fb.pathname = pathname === '/api/ai' ? '/api-ai.json' : '/api/ai';
    response = await env.ASSETS.fetch(new Request(fb.toString(), request));
  }
  return response;
}

async function handleAgentFriendly404(response, request, pathname, env) {
  if (response.status !== 404 || pathname.startsWith('/api/')) return null;
  if (wantsMarkdown(request)) return markdown404(pathname, request);
  // Asset bindings return an empty 404 for unknown paths even when the
  // directory contains a custom 404.html. Fetch its canonical extensionless
  // route explicitly; HTML handling maps /404 to /404.html without the
  // .html-to-extensionless redirect that a direct /404.html request gets.
  const notFoundUrl = new URL('/404', request.url);
  const notFoundPage = await env.ASSETS.fetch(
    new Request(notFoundUrl, { method: request.method === 'HEAD' ? 'HEAD' : 'GET' })
  );
  const pageHeaders = new Headers(notFoundPage.headers);
  if (pageHeaders.get('link') === discoveryLinkHeader('https://codevetter.com'))
    pageHeaders.delete('link');
  pageHeaders.set('vary', 'Accept, Accept-Encoding');
  pageHeaders.set('x-edge-cache', 'WORKER-ASSETS');
  if (
    notFoundPage.status === 200 &&
    (pageHeaders.get('content-type') || '').includes('text/html')
  ) {
    return new Response(request.method === 'HEAD' ? null : notFoundPage.body, {
      status: 404,
      headers: pageHeaders,
    });
  }
  const headers = new Headers(response.headers);
  headers.set('vary', 'Accept, Accept-Encoding');
  return new Response(response.body, { status: 404, headers });
}

function applyResponseHeaders(response, pathname) {
  const headers = new Headers(response.headers);
  headers.set('x-edge-cache', 'WORKER-ASSETS');
  if (pathname === '/api/ai' || pathname === '/api-ai.json') {
    headers.set('content-type', 'application/json; charset=utf-8');
    headers.set('access-control-allow-origin', '*');
    headers.set('RateLimit-Limit', '120');
    headers.set('RateLimit-Remaining', '119');
    headers.set('RateLimit-Reset', '60');
  }
  if (pathname === '/.well-known/ai-catalog.json') {
    headers.set('content-type', 'application/ai-catalog+json; charset=utf-8');
    headers.set('access-control-allow-origin', '*');
  }
  if (pathname.endsWith('.md')) {
    headers.set('content-type', 'text/markdown; charset=utf-8');
    headers.set('vary', 'Accept, Accept-Encoding');
  }
  // Always add Vary: Accept to HTML responses so caches know the
  // representation varies by Accept header (markdown negotiation).
  if (response.status === 200 && (headers.get('content-type') || '').includes('text/html')) {
    const existingVary = headers.get('vary');
    headers.set('vary', existingVary ? `${existingVary}, Accept` : 'Accept, Accept-Encoding');
    const markdown = markdownPathFor(pathname);
    headers.set(
      'link',
      `<${markdown}>; rel="alternate"; type="text/markdown", </sitemap-index.xml>; rel="sitemap"; type="application/xml", </openapi.json>; rel="service-desc"; type="application/vnd.oai.openapi+json", </api/ai>; rel="service-desc"; type="application/json", </.well-known/ai-catalog.json>; rel="ai-catalog"; type="application/ai-catalog+json"`
    );
  }
  return new Response(response.body, {
    status: response.status,
    statusText: response.statusText,
    headers,
  });
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    const pathname = url.pathname;

    // Older Repo Unpack canonicals used underscored section keys, while the
    // generated routes use hyphens. Redirect only when the target exists.
    const legacySection =
      (request.method === 'GET' || request.method === 'HEAD') &&
      pathname.match(/^\/unpack\/[^/]+\/([^/]*_[^/]*)$/);
    if (legacySection) {
      const target = new URL(url);
      target.pathname =
        pathname.slice(0, -legacySection[1].length) + legacySection[1].replaceAll('_', '-');
      const targetResponse = await env.ASSETS.fetch(new Request(target, { method: 'HEAD' }));
      if (targetResponse.ok) return Response.redirect(target, 301);
    }

    // /openapi.json — serve the spec directly.
    if (pathname === '/openapi.json' || pathname === '/openapi.yaml') {
      return serveOpenApiSpec();
    }

    const markdownResponse = await handleMarkdown(request, env.ASSETS);
    if (markdownResponse) return markdownResponse;

    const agentModeResponse = await tryAgentMode(request, url, pathname, env);
    if (agentModeResponse) return agentModeResponse;

    // JSON errors for /api/* paths that don't match a known surface.
    if (pathname.startsWith('/api/') && pathname !== '/api/ai' && pathname !== '/api-ai.json') {
      return jsonError(404, 'not_found', `Unknown API path: ${pathname}`, pathname);
    }

    // Apply agent rewrites (e.g. /api/ai → /api-ai.json physical file).
    let assetRequest = request;
    const rewrite = AGENT_REWRITES[pathname];
    if (rewrite) {
      const rewritten = new URL(url);
      rewritten.pathname = rewrite;
      assetRequest = new Request(rewritten.toString(), request);
    }

    const response = await fetchWithApiFallback(url, assetRequest, pathname, env);

    // Agent-friendly 404: return a markdown recovery body for unknown paths
    // when the client asks for markdown, or a plain 404 for HTML clients.
    const notFoundResponse = await handleAgentFriendly404(response, request, pathname, env);
    if (notFoundResponse) return notFoundResponse;

    const served = applyResponseHeaders(response, pathname);
    // Static assets already include discovery and Vary in the published _headers.
    if (served.headers.get('link') === discoveryLinkHeader('https://codevetter.com')) return served;
    return advertiseMarkdown(served, 'https://codevetter.com');
  },
};
