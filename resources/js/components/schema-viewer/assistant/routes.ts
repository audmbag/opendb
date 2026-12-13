/**
 * The addresses of the assistant of the diagram, written by hand while Laravel Rust has no typed routes like Wayfinder.
 */

/**
 * The exchange with the assistant, streamed.
 */
export const erdAssistantChatUrl = (projectId: string): string => `/${projectId}/erd/assistant/chat`;

/**
 * The changes of the assistant read against the database, with the statements they would run and the tables they
 * would draw.
 */
export const erdAssistantPreviewUrl = (projectId: string): string => `/${projectId}/erd/assistant/preview`;
