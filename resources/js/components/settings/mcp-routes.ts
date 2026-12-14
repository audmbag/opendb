/**
 * The addresses of the MCP tokens, written by hand while Laravel Rust has no typed routes like Wayfinder.
 */
export const mcpUrls = {
    tokens: '/mcp-tokens',
    token: (id: string) => `/mcp-tokens/${encodeURIComponent(id)}`,
    projects: '/projects',
};
