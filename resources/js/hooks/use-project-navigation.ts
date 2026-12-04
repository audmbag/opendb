import { usePage } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import type { LucideIcon } from 'lucide-react';
import { MessageSquareTextIcon } from 'lucide-react';
import { useMemo } from 'react';
import type { Project } from '@/types/models/project';

export type ProjectPage = {
    label: string;
    icon: LucideIcon;
    href: string;
    isActive: boolean;
};

/**
 * The pages of the current project, shown in its sidebar. Empty outside of a project. The tables, the SQL editor and
 * the diagram join the chat as they come.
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

        return [
            {
                label: t('projects.menu.chat'),
                icon: MessageSquareTextIcon,
                href: chatUrl,
                isActive: currentUrl === chatUrl || currentUrl.startsWith(`${chatUrl}/chat/`),
            },
        ];
    }, [project, currentUrl, t]);
}
