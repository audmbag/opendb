/**
 * The addresses of the SMTP server, of the allowed recipients and of the form of a mail, written by hand while Laravel
 * Rust has no typed routes like Wayfinder.
 */
export const mailUrls = {
    settings: '/mail-settings',
    test: '/mail-settings/test',
    recipients: '/mail-recipients',
    recipient: (id: number) => `/mail-recipients/${id}`,
    form: (conversationId: string, toolCallId: string) =>
        `/conversations/${conversationId}/tool-calls/${encodeURIComponent(toolCallId)}/mail`,
    attachments: (conversationId: string, toolCallId: string) =>
        `/conversations/${conversationId}/tool-calls/${encodeURIComponent(toolCallId)}/mail/attachments`,
};
