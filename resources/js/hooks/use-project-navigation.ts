import { usePage } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import type { LucideIcon } from 'lucide-react';
import { Code2Icon, GitCompareArrowsIcon, MessageSquareTextIcon, Table2Icon } from 'lucide-react';
import { useMemo } from 'react';
import { erdUrl as erdAddress } from '@/components/schema-viewer/routes';
import { sqlEditorUrl as sqlEditorAddress } from '@/components/sql-editor/routes';
import type { Project } from '@/types/models/project';

export type ProjectPage = {
    label: string;
    icon: LucideIcon;
    href: string;
    isActive: boolean;
};

/**
 * The pages of the current project, shown in its sidebar. Empty outside of a project.
 */
export function useProjectNavigation(): ProjectPage[] {
    const { t } = useLaravelReactI18n();
    const {
        url,
        props: { project },
    } = usePage<{ project?: Project }>();

    const currentUrl = url.split('?')[0];

    return useMemo(() => {
        if (!project) {
            return [];
        }

        const chatUrl = `/${project.id}`;
        const tablesUrl = `/${project.id}/tables`;
        const sqlEditorUrl = sqlEditorAddress(project.id);
        const erdUrl = erdAddress(project.id);

        return [
            {
                label: t('projects.menu.chat'),
                icon: MessageSquareTextIcon,
                href: chatUrl,
                isActive: currentUrl === chatUrl || currentUrl.startsWith(`${chatUrl}/chat/`),
            },
            {
                label: t('projects.menu.tables'),
                icon: Table2Icon,
                href: tablesUrl,
                isActive: currentUrl === tablesUrl || currentUrl.startsWith(`${tablesUrl}/`),
            },
            {
                label: t('projects.menu.sql_editor'),
                icon: Code2Icon,
                href: sqlEditorUrl,
                isActive: currentUrl === sqlEditorUrl,
            },
            {
                label: t('projects.menu.erd'),
                icon: GitCompareArrowsIcon,
                href: erdUrl,
                isActive: currentUrl === erdUrl,
            },
        ];
    }, [project, currentUrl, t]);
}
