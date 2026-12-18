/**
 * Whether the page shows in the desktop app of opendb, which lets it use the dialogs of the system and the file manager.
 */
export function inDesktopApp(): boolean {
    return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

/**
 * Let the person choose a folder, or a file of one of the extensions, with the dialog of the system: the chosen path, or
 * null when the dialog is closed.
 */
export async function chooseWithSystem(options: {
    title: string;
    folder?: boolean;
    extensions?: string[];
    defaultPath?: string;
}): Promise<string | null> {
    const { open } = await import('@tauri-apps/plugin-dialog');
    const extensions = options.extensions ?? [];
    const chosen = await open({
        title: options.title,
        directory: options.folder ?? false,
        multiple: false,
        defaultPath: options.defaultPath || undefined,
        filters: extensions.length
            ? [{ name: extensions.map((extension) => `.${extension}`).join(', '), extensions }]
            : undefined,
    });

    return typeof chosen === 'string' ? chosen : null;
}

/**
 * Show a file in its folder, in the file manager of the system.
 */
export async function revealInFolder(path: string): Promise<void> {
    const { invoke } = await import('@tauri-apps/api/core');

    await invoke('plugin:opener|reveal_item_in_dir', { paths: [path] });
}

/**
 * Whether the page draws the bar of the window and its buttons: in the app on Linux and Windows, where the window has
 * no bar of the system. macOS keeps its own buttons.
 */
export function drawsWindowBar(): boolean {
    return inDesktopApp() && !onMacOs();
}

/**
 * The window of the app, for the bar the page draws.
 */
export async function appWindow() {
    const { getCurrentWindow } = await import('@tauri-apps/api/window');

    return getCurrentWindow();
}

/**
 * On macOS, give the bar of the system the color of the page, and again whenever its theme changes.
 */
export function matchWindowBarToPage(): void {
    if (!inDesktopApp() || !onMacOs()) {
        return;
    }

    const match = async () => (await appWindow()).setBackgroundColor(pageBackground());

    void match();
    new MutationObserver(() => void match()).observe(document.documentElement, {
        attributes: true,
        attributeFilter: ['class', 'data-theme'],
    });
}

function onMacOs(): boolean {
    return navigator.userAgent.includes('Mac OS X');
}

/**
 * The background of the page in RGB, which the window understands: the theme writes it in OKLCH.
 */
function pageBackground(): [number, number, number] {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 1;
    const context = canvas.getContext('2d', { willReadFrequently: true });

    if (!context) {
        return [10, 10, 10];
    }

    context.fillStyle = getComputedStyle(document.body).backgroundColor;
    context.fillRect(0, 0, 1, 1);
    const [red, green, blue] = context.getImageData(0, 0, 1, 1).data;

    return [red, green, blue];
}
