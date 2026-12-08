import { useHttp, usePage } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { EraserIcon, LoaderIcon, NotebookPenIcon, PlusIcon, SaveIcon, Trash2Icon } from 'lucide-react';
import type React from 'react';
import { useEffect, useState } from 'react';
import { toast } from 'sonner';
import CardFrame from '@/components/card-frame';
import { EmptyState } from '@/components/empty-state';
import Button from '@/components/form/button';
import Input from '@/components/form/input';
import { Badge } from '@/components/reui/badge';
import { Muted } from '@/components/typograpfy/typography';
import type { Project } from '@/types/models/project';

/**
 * The key naming each field of the memory in the messages, as the request names its attributes in opendb.
 */
const attributeKey = (field: string): string =>
    field === 'entries' ? 'attributes.memory' : field.endsWith('.date') ? 'attributes.date' : 'attributes.entry';
import { translateError } from '@/lib/i18n';

type MemoryEntry = {
    date: string | null;
    note: string;
};

type MemoryResponse = {
    data: MemoryEntry[];
    max?: number;
    message?: string;
};

/**
 * What the agent remembers about the project between its conversations, injected in its instructions.
 */
export default function MemoryProjectSettings() {
    const { t } = useLaravelReactI18n();
    const { project } = usePage<{ project: Project }>().props;

    const [entries, setEntries] = useState<MemoryEntry[]>([]);
    const [max, setMax] = useState(100);
    const [newNote, setNewNote] = useState('');
    const [isDirty, setIsDirty] = useState(false);

    const loader = useHttp<null, MemoryResponse>();
    const form = useHttp<{ entries: MemoryEntry[] }, MemoryResponse>({
        entries: [],
    });

    // The request methods of useHttp keep their identity between renders, unlike the object holding them.
    const { get: getMemory } = loader;
    const memoryUrl = `/projects/${project.id}/settings/memory`;

    useEffect(() => {
        void getMemory(memoryUrl, {
            onSuccess: (response) => {
                setEntries(response.data);
                setMax(response.max ?? 100);
            },
        });
    }, [getMemory, memoryUrl]);

    const errorOf = (field: string): string | undefined =>
        translateError(t, field, (form.errors as Record<string, string | undefined>)[field], attributeKey(field));

    form.transform(() => ({ entries }));

    const change = (update: (current: MemoryEntry[]) => MemoryEntry[]) => {
        setEntries(update);
        setIsDirty(true);
    };

    const addEntry = (event: React.FormEvent) => {
        event.preventDefault();

        if (newNote.trim() === '') {
            return;
        }

        change((current) => [...current, { date: null, note: newNote.trim() }]);
        setNewNote('');
    };

    const save = () => {
        void form.put(memoryUrl, {
            onSuccess: (response) => {
                toast.success(t(response.message ?? ''));
                setEntries(response.data);
                setIsDirty(false);
            },
        });
    };

    if (loader.processing) {
        return (
            <div className="flex justify-center py-8">
                <LoaderIcon className="animate-spin" />
            </div>
        );
    }

    return (
        <CardFrame
            title={t('projects.settings.memory.title')}
            description={t('projects.settings.memory.description')}
            icon={NotebookPenIcon}
            badge={<Badge variant="secondary">{`${entries.length} / ${max}`}</Badge>}
            actions={
                <>
                    <Button
                        variant="ghost"
                        size="sm"
                        icon={EraserIcon}
                        disabled={entries.length === 0}
                        onClick={() => change(() => [])}
                        confirmation={{
                            title: t('projects.settings.memory.clear_title'),
                            description: t('projects.settings.memory.clear_description'),
                            confirmText: t('projects.settings.memory.clear'),
                            icon: EraserIcon,
                        }}
                    >
                        {t('projects.settings.memory.clear_all')}
                    </Button>
                    <Button icon={SaveIcon} size="sm" processing={form.processing} disabled={!isDirty} onClick={save}>
                        {t('common.save')}
                    </Button>
                </>
            }
        >
            <div className="flex flex-col gap-4">
                {entries.length === 0 ? (
                    <EmptyState
                        title={t('projects.settings.memory.empty')}
                        icon={NotebookPenIcon}
                        description={t('projects.settings.memory.empty_description')}
                    />
                ) : (
                    <div className="flex max-h-80 flex-col gap-2 overflow-y-auto">
                        {entries.map((entry, index) => (
                            <div key={index} className="flex items-start gap-2">
                                <Input
                                    className="flex-1"
                                    name={`entries.${index}.note`}
                                    value={entry.note}
                                    aria-label={t('projects.settings.memory.entry', { number: index + 1 })}
                                    onChange={(event) =>
                                        change((current) =>
                                            current.map((item, itemIndex) =>
                                                itemIndex === index
                                                    ? {
                                                          ...item,
                                                          note: event.target.value,
                                                      }
                                                    : item,
                                            ),
                                        )
                                    }
                                    error={errorOf(`entries.${index}.note`) ?? errorOf(`entries.${index}.date`)}
                                />
                                <Muted className="w-22 shrink-0 pt-2 text-xs">
                                    {entry.date ?? t('projects.settings.memory.new')}
                                </Muted>
                                <Button
                                    variant="ghost"
                                    size="icon"
                                    icon={Trash2Icon}
                                    tooltip={t('projects.settings.memory.remove_entry')}
                                    onClick={() =>
                                        change((current) => current.filter((_, itemIndex) => itemIndex !== index))
                                    }
                                />
                            </div>
                        ))}
                    </div>
                )}
                {errorOf('entries') && <Muted className="text-xs text-destructive">{errorOf('entries')}</Muted>}
                <form className="flex items-start gap-2" onSubmit={addEntry}>
                    <Input
                        className="flex-1"
                        name="newNote"
                        placeholder={t('projects.settings.memory.placeholder')}
                        value={newNote}
                        onChange={(event) => setNewNote(event.target.value)}
                    />
                    <Button
                        type="submit"
                        variant="outline"
                        icon={PlusIcon}
                        disabled={newNote.trim() === '' || entries.length >= max}
                    >
                        {t('common.add')}
                    </Button>
                </form>
            </div>
        </CardFrame>
    );
}
