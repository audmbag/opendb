import { Deferred, usePage } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { FolderOpenIcon } from 'lucide-react';
import { EmptyState } from '@/components/empty-state';
import ProjectItem, { ProjectItemSkeleton } from '@/components/project/project-item';
import { Frame, FrameHeader, FramePanel, FrameTitle } from '@/components/reui/frame';
import type { Project } from '@/types/models/project';

export function RecentProjects() {
    const { t } = useLaravelReactI18n();

    const {
        props: { recentProjects, projectCount },
    } = usePage<{ recentProjects: Project[]; projectCount: number }>();

    return (
        <Frame className="w-full">
            {!!projectCount && (
                <FrameHeader className="flex flex-row items-center justify-between">
                    <FrameTitle>{t('projects.recent')}</FrameTitle>
                </FrameHeader>
            )}
            <Deferred fallback={<ProjectItemSkeleton count={projectCount} />} data="recentProjects">
                {recentProjects?.length ? (
                    recentProjects.map((project) => <ProjectItem key={project.id} project={project} />)
                ) : (
                    <FramePanel>
                        <EmptyState
                            title={t('projects.no_recent')}
                            description={t('projects.no_recent_description')}
                            icon={FolderOpenIcon}
                        />
                    </FramePanel>
                )}
            </Deferred>
        </Frame>
    );
}
