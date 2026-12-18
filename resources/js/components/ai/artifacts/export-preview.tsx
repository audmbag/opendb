import { useLaravelReactI18n } from 'laravel-react-i18n';
import { usePage } from '@inertiajs/react';
import { DownloadIcon, FolderOpenIcon } from 'lucide-react';
import { useConversationId } from '@/components/ai/artifacts/format';
import FileRow, { fileExtension } from '@/components/ai/file-row';
import { Badge } from '@/components/reui/badge';
import { Button, buttonVariants } from '@/components/ui/button';
import { cn } from '@/lib/utils';
import { artifactUrl } from '@/components/ai/artifacts/routes';
import { inDesktopApp, revealInFolder } from '@/lib/desktop';
import type { Project } from '@/types/models/project';
import type { ExportDatabaseToolUIPart } from '@/types/agent';

type Props = {
    part: ExportDatabaseToolUIPart;
    /**
     * Whether the tool call is saved: the archive is downloaded from the path saved with it.
     */
    enabled: boolean;
    className?: string;
};

export default function ExportPreview({ part, enabled, className }: Props) {
    const { t, tChoice } = useLaravelReactI18n();
    const conversationId = useConversationId();
    const { project } = usePage<{ project?: Project }>().props;

    if (!part.output?.success) {
        return null;
    }

    const { path, format, tables, rows, bytes, modified_at } = part.output;
    const fileName = path.split('/').pop() ?? path;

    return (
        <div className="w-full max-w-228 min-w-0">
            <FileRow
                className={cn('bg-card', className)}
                file={{
                    path,
                    name: fileName,
                    extension: fileExtension(fileName),
                    size: bytes,
                    modified_at: modified_at ?? null,
                    error: null,
                }}
                badges={
                    <>
                        <Badge variant="outline" size="sm">
                            {t(`exports.short_formats.${format}`)}
                        </Badge>
                        {tables === 'query' && (
                            <Badge variant="success-light" size="sm">
                                {tChoice('tables.counts.rows', rows ?? 0)}
                            </Badge>
                        )}
                        {tables === 'all' && (
                            <Badge variant="success-light" size="sm">
                                {t('exports.all_tables')}
                            </Badge>
                        )}
                        {Array.isArray(tables) &&
                            tables.map((table) => (
                                <Badge key={table} variant="success-light" size="sm">
                                    {table}
                                </Badge>
                            ))}
                    </>
                }
                action={
                    enabled ? (
                        <div className="flex gap-2">
                            {inDesktopApp() && project && (
                                <Button
                                    variant="outline"
                                    size="sm"
                                    onClick={() => void revealInFolder(pathInProject(project.path, path))}
                                >
                                    <FolderOpenIcon />
                                    {t('common.show_in_folder')}
                                </Button>
                            )}
                            <a
                                className={buttonVariants({
                                    variant: 'outline',
                                    size: 'sm',
                                })}
                                href={artifactUrl(conversationId, part.toolCallId, 'download')}
                                download={fileName}
                            >
                                <DownloadIcon />
                                {t('common.download')}
                            </a>
                        </div>
                    ) : (
                        <Button variant="outline" size="sm" disabled>
                            <DownloadIcon />
                            {t('common.download')}
                        </Button>
                    )
                }
            />
        </div>
    );
}

/**
 * The path of a file of the project on the disk, written with the separator of the project's own path.
 */
function pathInProject(root: string, relative: string): string {
    const separator = root.includes('\\') ? '\\' : '/';

    return [root.replace(/[\\/]+$/, ''), ...relative.split(/[\\/]+/).filter(Boolean)].join(separator);
}
