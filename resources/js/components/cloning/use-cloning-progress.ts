import { useHttp } from '@inertiajs/react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { xsrfToken } from '@/lib/xsrf';

/**
 * The progress of a cloning, as `app::cloning::progress::ProgressState` sends it.
 */
export type CloningProgress = {
    phase: 'preparing' | 'schema' | 'tables';
    table: string | null;
    tablePosition: number;
    tableCount: number;
    tableRows: number;
    tableExpectedRows: number | null;
    cancelling: boolean;
};

/**
 * The server answers an empty object once the cloning is over, or before it starts.
 */
type ProgressResponse = CloningProgress | Record<string, never>;

const isProgress = (response: ProgressResponse | undefined): response is CloningProgress =>
    typeof response?.phase === 'string';

/**
 * The page reads the progress each second: the server stops the cloning once it no longer does.
 */
const POLL_INTERVAL_MS = 1000;

/**
 * Follows the cloning `cloningId` while `running` is true: its progress, the elapsed time and its cancellation. Leaving
 * the page, reloading it or closing the window cancels the cloning, as the Cancel button does.
 */
export function useCloningProgress(projectId: string | undefined, cloningId: string, running: boolean) {
    const [progress, setProgress] = useState<CloningProgress | null>(null);
    const [elapsedSeconds, setElapsedSeconds] = useState(0);
    const [cancelRequested, setCancelRequested] = useState(false);
    const { get } = useHttp<null, ProgressResponse>();

    const cancelUrl = projectId ? `/projects/${projectId}/cloning/${cloningId}/cancel` : null;

    /**
     * A `keepalive` request: the browser sends it through even as the page closes.
     */
    const sendCancel = useCallback(() => {
        if (!cancelUrl) {
            return;
        }

        const token = xsrfToken();

        fetch(cancelUrl, {
            method: 'POST',
            keepalive: true,
            credentials: 'same-origin',
            headers: {
                Accept: 'application/json',
                'X-Requested-With': 'XMLHttpRequest',
                ...(token ? { 'X-XSRF-TOKEN': token } : {}),
            },
        }).catch(() => null);
    }, [cancelUrl]);

    // A cancellation sent before the server follows the cloning would be lost: it is sent again.
    const cancelRequestedRef = useRef(false);

    const cancel = useCallback(() => {
        cancelRequestedRef.current = true;
        setCancelRequested(true);
        sendCancel();
    }, [sendCancel]);

    useEffect(() => {
        if (!running || !projectId) {
            return;
        }

        let stopped = false;
        let timer: number | undefined;

        const poll = () => {
            get(`/projects/${projectId}/cloning/${cloningId}/progress`, {
                onHttpException: () => false,
                onNetworkError: () => false,
            })
                .then((response) => {
                    if (stopped || !isProgress(response)) {
                        return;
                    }

                    setProgress(response);

                    if (cancelRequestedRef.current && !response.cancelling) {
                        sendCancel();
                    }
                })
                .catch(() => null)
                .finally(() => {
                    if (!stopped) {
                        timer = window.setTimeout(poll, POLL_INTERVAL_MS);
                    }
                });
        };

        poll();

        return () => {
            stopped = true;
            window.clearTimeout(timer);
        };
    }, [get, projectId, cloningId, running, sendCancel]);

    useEffect(() => {
        if (!running) {
            return;
        }

        const startedAt = Date.now();
        const timer = window.setInterval(() => setElapsedSeconds(Math.floor((Date.now() - startedAt) / 1000)), 1000);

        return () => window.clearInterval(timer);
    }, [running]);

    useEffect(() => {
        if (!running) {
            return;
        }

        const warnBeforeLeaving = (event: BeforeUnloadEvent) => event.preventDefault();

        window.addEventListener('beforeunload', warnBeforeLeaving);
        window.addEventListener('pagehide', sendCancel);

        return () => {
            window.removeEventListener('beforeunload', warnBeforeLeaving);
            window.removeEventListener('pagehide', sendCancel);
        };
    }, [running, sendCancel]);

    // A visit inside the application unmounts the window without closing the page.
    const runningRef = useRef(running);
    const sendCancelRef = useRef(sendCancel);

    useEffect(() => {
        runningRef.current = running;
        sendCancelRef.current = sendCancel;
    }, [running, sendCancel]);

    useEffect(
        () => () => {
            if (runningRef.current) {
                sendCancelRef.current();
            }
        },
        [],
    );

    return {
        progress,
        elapsedSeconds,
        cancel,
        isCancelling: cancelRequested || progress?.cancelling === true,
    };
}
