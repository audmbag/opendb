import { router, useHttp, usePage } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { FolderIcon, SaveIcon } from 'lucide-react';
import type React from 'react';
import { toast } from 'sonner';
import CardFrame from '@/components/card-frame';
import Button from '@/components/form/button';
import Input from '@/components/form/input';
import InputFile from '@/components/form/input-file';
import Textarea from '@/components/form/textarea';
import { Muted } from '@/components/typograpfy/typography';
import { translateErrors } from '@/lib/i18n';
import type { Project } from '@/types/models/project';

type ProjectInfoForm = { name: string; description: string; path: string };

/**
 * The name, the description and the working directory of the project.
 */
export default function GeneralProjectSettings() {
    const { t } = useLaravelReactI18n();
    const { project } = usePage<{ project: Project }>().props;

    const form = useHttp<ProjectInfoForm, { message: string }>({
        name: project.name,
        description: project.description ?? '',
        path: project.path,
    });
    const errors = translateErrors(form.errors);

    const save = (event: React.FormEvent) => {
        event.preventDefault();

        form.put(`/projects/${project.id}/settings/info`, {
            onSuccess: (response) => {
                toast.success(t(response.message));
                form.setDefaults();
                router.reload({ only: ['project'] });
            },
        }).catch(() => null);
    };

    return (
        <CardFrame
            title={t('projects.steps.project_description')}
            description={t('projects.settings.general.description')}
            icon={FolderIcon}
        >
            <form className="flex flex-col gap-4" onSubmit={save}>
                <Input
                    label={t('projects.form.name')}
                    name="name"
                    value={form.data.name}
                    onChange={(event) => form.setData('name', event.target.value)}
                    error={errors.name}
                />
                <Textarea
                    label={t('projects.form.description')}
                    name="description"
                    className="max-h-52"
                    value={form.data.description}
                    onChange={(event) => form.setData('description', event.target.value)}
                    error={errors.description}
                />
                <div className="flex flex-col gap-1">
                    <InputFile
                        name="path"
                        onlyFolders
                        value={form.data.path}
                        onChange={(path) => form.setData('path', path)}
                        error={errors.path}
                    />
                    <Muted className="text-xs">{t('projects.settings.general.path_description')}</Muted>
                </div>
                <div className="flex justify-end">
                    <Button type="submit" icon={SaveIcon} processing={form.processing} disabled={!form.isDirty}>
                        {t('common.save')}
                    </Button>
                </div>
            </form>
        </CardFrame>
    );
}
