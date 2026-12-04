/**
 * Every keyboard shortcut of the application, listed in the settings. Each key is shown as written on the keyboard.
 * The labels, the descriptions and the named keys are keys of lang/{locale}.json. The shortcuts of the conversations,
 * of the messages, of the tables and of the diagrams come with their pages.
 */
export type ShortcutGroup = {
    label: string;
    shortcuts: { description: string; keys: string[][] }[];
};

export const SHORTCUT_GROUPS: ShortcutGroup[] = [
    {
        label: 'shortcuts.groups.application',
        shortcuts: [
            {
                description: 'shortcuts.command_palette',
                keys: [['Ctrl', 'K']],
            },
            { description: 'shortcuts.settings', keys: [['Ctrl', ',']] },
            { description: 'shortcuts.open_project', keys: [['Ctrl', 'O']] },
            {
                description: 'shortcuts.new_project',
                keys: [['Ctrl', 'Shift', 'N']],
            },
        ],
    },
];
