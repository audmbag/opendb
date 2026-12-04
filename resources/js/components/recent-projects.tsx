import { Deferred, usePage } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { FolderOpenIcon, FolderPlusIcon } from 'lucide-react';
import { EmptyState } from '@/components/empty-state';
import Button from '@/components/form/button';
import CloningDatabaseModal from '@/components/modals/cloning-database-modal';
import CreateProjectModal from '@/components/modals/create-project-modal';
import ProjectItem, { ProjectItemSkeleton } from '@/components/project/project-item';
import { Frame, FrameHeader, FramePanel, FrameTitle } from '@/components/reui/frame';
import { useProjectModal } from '@/hooks/use-project-modal';
import type { Project } from '@/types/models/project';

export function RecentProjects() {
    const { t } = useLaravelReactI18n();

    const {
        props: { recentProjects, projectCount },
    } = usePage<{ recentProjects: Project[]; projectCount: number }>();

    const { setOpen } = useProjectModal();

    return (
        <>
            <CreateProjectModal />
            <CloningDatabaseModal />
            <Frame className="w-full">
                {!!projectCount && (
                    <FrameHeader className="flex flex-row items-center justify-between">
                        <FrameTitle>{t('projects.recent')}</FrameTitle>
                        <div>
                            <Button onClick={() => setOpen(true)} icon={FolderPlusIcon}>
                                {t('projects.create')}
                            </Button>
                        </div>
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
                                actions={[
                                    {
                                        label: t('projects.create'),
                                        onClick: () => setOpen(true),
                                        icon: FolderPlusIcon,
                                    },
                                ]}
                            />
                        </FramePanel>
                    )}
                </Deferred>
            </Frame>
        </>
    );
}
