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
