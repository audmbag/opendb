import { useLaravelReactI18n } from 'laravel-react-i18n';
import { LockIcon, LockOpenIcon } from 'lucide-react';
import Tooltip from '@/components/tooltip';
import { Badge } from '@/components/ui/badge';
import { Switch } from '@/components/ui/switch';
import { useProjectReadOnly } from '@/hooks/use-project-read-only';
import { cn } from '@/lib/utils';

/** A read-only project, told by the full contrast of its text and its closed lock rather than by a color. */
const LOCKED = 'border-foreground/25 bg-accent text-foreground';

/**
 * The read-only mode of the project, in the bar of its database on every page: a switch for who manages the project,
 * a badge for the others while it is on.
 */
export function ReadOnlyToggle() {
    const { t } = useLaravelReactI18n();
    const { readOnly, canChange, changing, change } = useProjectReadOnly();

    if (!canChange) {
        return readOnly ? (
            <Tooltip value={t('projects.read_only.locked')}>
                <Badge
                    variant="outline"
                    tabIndex={0}
                    className={cn(
                        'h-8 gap-1.5 px-2.5 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none',
                        LOCKED,
                    )}
                >
                    <LockIcon className="size-3.5" aria-hidden="true" />
                    {t('projects.read_only.label')}
                </Badge>
            </Tooltip>
        ) : null;
    }

    return (
        <Tooltip value={t('projects.read_only.description')}>
            <label
                className={cn(
                    'flex h-8 shrink-0 cursor-pointer items-center gap-2 rounded-md border px-2.5 text-xs font-medium whitespace-nowrap transition-colors',
                    readOnly ? LOCKED : 'bg-secondary text-muted-foreground hover:text-foreground',
                )}
            >
                {readOnly ? (
                    <LockIcon className="size-3.5" aria-hidden="true" />
                ) : (
                    <LockOpenIcon className="size-3.5" aria-hidden="true" />
                )}
                {t('projects.read_only.label')}
                <Switch
                    size="sm"
                    checked={readOnly}
                    disabled={changing}
                    onCheckedChange={(checked) => void change(checked)}
                />
            </label>
        </Tooltip>
    );
}
