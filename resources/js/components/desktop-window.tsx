import { useLaravelReactI18n } from 'laravel-react-i18n';
import { CopyIcon, MinusIcon, SquareIcon, XIcon } from 'lucide-react';
import { useEffect, useState } from 'react';
import { Button } from '@/components/ui/button';
import { appWindow, drawsWindowBar } from '@/lib/desktop';
import { cn } from '@/lib/utils';

/**
 * The buttons that reduce, enlarge and close the window of the desktop app, where the window has no bar of the
 * system. Nothing elsewhere.
 */
export function WindowControls({ className }: { className?: string }) {
    const { t } = useLaravelReactI18n();
    const maximized = useMaximized();

    if (!drawsWindowBar()) {
        return null;
    }

    return (
        <div className={cn('flex shrink-0 items-center gap-1', className)}>
            <Button
                variant="ghost"
                size="icon-sm"
                aria-label={t('desktop.minimize')}
                onClick={() => void appWindow().then((window) => window.minimize())}
            >
                <MinusIcon />
            </Button>
            <Button
                variant="ghost"
                size="icon-sm"
                aria-label={maximized ? t('desktop.restore') : t('desktop.maximize')}
                onClick={() => void appWindow().then((window) => window.toggleMaximize())}
            >
                {maximized ? <CopyIcon className="size-3.5 -scale-x-100" /> : <SquareIcon className="size-3.5" />}
            </Button>
            <Button
                variant="ghost"
                size="icon-sm"
                aria-label={t('desktop.close')}
                className="hover:bg-destructive hover:text-white dark:hover:bg-destructive"
                onClick={() => void appWindow().then((window) => window.close())}
            >
                <XIcon />
            </Button>
        </div>
    );
}

/**
 * The bar of the window on the pages without a header of their own: the window moves by it, and its buttons are on
 * the right.
 */
export function WindowBar() {
    if (!drawsWindowBar()) {
        return null;
    }

    return (
        <div
            data-tauri-drag-region="deep"
            className="fixed inset-x-0 top-0 z-40 flex h-11 items-center justify-end px-2"
        >
            <WindowControls />
        </div>
    );
}

/**
 * Whether the window fills the screen, followed as it changes size.
 */
function useMaximized(): boolean {
    const [maximized, setMaximized] = useState(false);

    useEffect(() => {
        if (!drawsWindowBar()) {
            return;
        }

        let stopped = false;
        let unlisten: (() => void) | undefined;

        void appWindow().then(async (window) => {
            const update = async () => setMaximized(await window.isMaximized());
            await update();
            const stop = await window.onResized(() => void update());

            if (stopped) {
                stop();
            } else {
                unlisten = stop;
            }
        });

        return () => {
            stopped = true;
            unlisten?.();
        };
    }, []);

    return maximized;
}
