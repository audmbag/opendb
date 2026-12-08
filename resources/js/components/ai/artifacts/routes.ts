import { queryString } from '@/components/tables/routes';
import type { QueryParams } from '@/components/tables/routes';

/**
 * The data the page reads for each kind of artifact.
 */
export type ArtifactKind =
    | 'results'
    | 'kpis'
    | 'chart'
    | 'profile'
    | 'record'
    | 'explain'
    | 'write-preview'
    | 'download';

/**
 * The address of the data of an artifact, from the call of the tool that displays it, written by hand while Laravel
 * Rust has no typed routes like Wayfinder.
 */
export const artifactUrl = (
    conversationId: string,
    toolCallId: string,
    kind: ArtifactKind,
    query: QueryParams = {},
): string =>
    `/conversations/${conversationId}/tool-calls/${encodeURIComponent(toolCallId)}/artifact/${kind}${queryString(query)}`;
