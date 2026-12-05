import { useHttp } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { useEffect, useState } from 'react';
import { trans, translateMessage } from '@/lib/i18n';

/**
 * Delays before asking again for an artifact whose tool call is not saved yet: the message is stored right after the stream ends.
 */
const RETRY_DELAYS = [1000, 2000, 4000];

/**
 * Whether the element has scrolled into view once, watched until then.
 */
function useSeenOnce(): { ref: (element: HTMLElement | null) => void; seen: boolean } {
    const [element, setElement] = useState<HTMLElement | null>(null);
    const [seen, setSeen] = useState(false);

    useEffect(() => {
        if (!element || seen) {
            return;
        }

        const observer = new IntersectionObserver(
            (entries) => {
                if (entries.some((entry) => entry.isIntersecting)) {
                    setSeen(true);
                    observer.disconnect();
                }
            },
            { threshold: 0.1 },
        );

        observer.observe(element);

        return () => observer.disconnect();
    }, [element, seen]);

    return { ref: setElement, seen };
}

/**
 * Load the data of an artifact once it scrolls into view, and again whenever its URL changes. The server explains a
 * failure with a message of its own or the one of the database.
 */
export function useToolArtifact<T>(url: string, enabled = true) {
    const { t } = useLaravelReactI18n();
    const [data, setData] = useState<T | null>(null);
    const [error, setError] = useState<string | null>(null);
    const [attempt, setAttempt] = useState(0);

    const { get, processing } = useHttp<null, { data: T }>();

    const { ref, seen } = useSeenOnce();

    useEffect(() => {
        if (!seen || !enabled) {
            return;
        }

        get(url, {
            onSuccess: (response) => {
                setError(null);
                setData(response.data);
            },
            onError: (errors) => {
                const message = Object.values(errors)[0];

                setError(message ? translateMessage(t, message) : trans('ai.artifacts.unavailable'));
            },
            onHttpException: (response) => {
                if (response.status === 404 && attempt < RETRY_DELAYS.length) {
                    setTimeout(() => setAttempt(attempt + 1), RETRY_DELAYS[attempt]);

                    return;
                }

                setError(trans('ai.artifacts.unavailable'));
            },
            onNetworkError: () => setError(trans('ai.artifacts.unavailable')),
        }).catch(() => null);
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [seen, enabled, url, attempt]);

    return { ref, data, error, processing: processing || (data === null && error === null) };
}
