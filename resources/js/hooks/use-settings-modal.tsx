import { useLaravelReactI18n } from 'laravel-react-i18n';
import {
    BotIcon,
    BrainIcon,
    FileDownIcon,
    InfoIcon,
    KeyboardIcon,
    MailIcon,
    Settings2Icon,
    UserIcon,
} from 'lucide-react';
import { createContext, lazy, Suspense, useCallback, useContext, useMemo, useState } from 'react';
import type React from 'react';
import { useHotkeys } from 'react-hotkeys-hook';
import type { SmallSidebarNavItem, SmallSidebarNavItemValue } from '@/components/sm-side-bar/types';

const GeneralSettings = lazy(() => import('../components/settings/general-settings'));
const ShortcutsSettings = lazy(() => import('../components/settings/shortcuts-settings'));
const AccountSettings = lazy(() => import('../components/settings/account-settings'));
const AgentSettings = lazy(() => import('../components/settings/agent-settings'));
const ExportSettings = lazy(() => import('../components/settings/export-settings'));
const MailSettings = lazy(() => import('../components/settings/mail-settings'));
const ModelsSettings = lazy(() => import('../components/settings/models-settings'));
const AboutSettings = lazy(() => import('../components/settings/about-settings'));

const lazyPage = (page: React.ReactNode) => <Suspense>{page}</Suspense>;

/**
 * The sections of the settings, their name and group being keys of lang/{locale}.json. The settings of MCP, of the
 * mail, the usage, the users and the roles come with their features.
 */
const SETTINGS_NAV_ITEMS: SmallSidebarNavItem[] = [
    {
        value: 'general',
        name: 'settings.nav.general',
        icon: Settings2Icon,
        component: lazyPage(<GeneralSettings />),
        group: 'settings.nav.groups.desktop',
    },
    {
        value: 'shortcuts',
        name: 'settings.nav.shortcuts',
        icon: KeyboardIcon,
        component: lazyPage(<ShortcutsSettings />),
        group: 'settings.nav.groups.desktop',
    },
    {
        value: 'account',
        name: 'settings.nav.account',
        icon: UserIcon,
        component: lazyPage(<AccountSettings />),
        group: 'settings.nav.groups.user',
    },
    {
        value: 'agent',
        name: 'settings.nav.agent',
        icon: BotIcon,
        component: lazyPage(<AgentSettings />),
        group: 'settings.nav.groups.user',
    },
    {
        value: 'exports',
        name: 'settings.nav.exports',
        icon: FileDownIcon,
        component: lazyPage(<ExportSettings />),
        group: 'settings.nav.groups.user',
    },
    {
        value: 'models',
        name: 'settings.nav.models',
        icon: BrainIcon,
        component: lazyPage(<ModelsSettings />),
        group: 'settings.nav.groups.server',
    },
    {
        value: 'mail',
        name: 'settings.nav.mail',
        icon: MailIcon,
        component: lazyPage(<MailSettings />),
        group: 'settings.nav.groups.server',
    },
    {
        value: 'about',
        name: 'settings.nav.about',
        icon: InfoIcon,
        component: lazyPage(<AboutSettings />),
        group: 'settings.nav.groups.application',
    },
];

/**
 * The sections of the settings, named in the language of the interface.
 */
export function useSettingsNavItems(): SmallSidebarNavItem[] {
    const { t } = useLaravelReactI18n();

    return useMemo(
        () =>
            SETTINGS_NAV_ITEMS.map((item) => ({
                value: item.value,
                icon: item.icon,
                component: item.component,
                name: t(item.name),
                group: item.group && t(item.group),
            })),
        [t],
    );
}

type SettingsContextType = {
    isOpen: boolean;
    open: (targetTab?: SmallSidebarNavItemValue) => void;
    targetTab: SmallSidebarNavItemValue | undefined;
    close: () => void;
};

const SettingsContext = createContext<SettingsContextType>({
    isOpen: false,
    open: () => {},
    targetTab: undefined,
    close: () => {},
});

/**
 * Whether the settings are open, and on which section. Ctrl+, opens them on the section asked last, or closes them.
 */
const SettingsProvider = ({ children }: { children: React.ReactNode }) => {
    const [isOpen, setIsOpen] = useState(false);
    const [targetTab, setTargetTab] = useState<SmallSidebarNavItemValue | undefined>(undefined);

    const open = useCallback((tab?: SmallSidebarNavItemValue) => {
        setIsOpen(true);
        setTargetTab((previous) => tab ?? previous);
    }, []);

    const close = useCallback(() => setIsOpen(false), []);

    useHotkeys('mod+,', () => setIsOpen((previous) => !previous), {
        preventDefault: true,
        useKey: true,
        delimiter: '|',
    });

    const value = useMemo(() => ({ isOpen, open, targetTab, close }), [isOpen, open, targetTab, close]);

    return <SettingsContext value={value}>{children}</SettingsContext>;
};

const useSettingsDialog = () => useContext(SettingsContext);

export { SettingsProvider, useSettingsDialog };
