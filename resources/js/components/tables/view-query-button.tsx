import { useLaravelReactI18n } from 'laravel-react-i18n';
import { CodeIcon } from 'lucide-react';
import { useState } from 'react';
import { CodeBlockActions, CodeBlockCopyButton, CodeBlockHeader, CodeBlockTitle } from '@/components/code-block';
import Button from '@/components/form/button';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import SqlCodeBlock from './sql-code-block';

type Props = {
    sql: string | null;
    /**
     * Whether the tab is shown: the statement of a hidden tab would otherwise stay over the shown one.
     */
    active: boolean;
};

/**
 * The statement that read the rows shown in the grid, with the values of the filters written in.
 */
export default function ViewQueryButton({ sql, active }: Props) {
    const { t } = useLaravelReactI18n();
    const [open, setOpen] = useState(false);

    return (
        <Popover open={open && active} onOpenChange={setOpen}>
            <PopoverTrigger asChild>
                <Button
                    variant="ghost"
                    size="icon-sm"
                    disabled={!sql}
                    aria-label={t('tables.view_query.label')}
                    tooltip={t('tables.view_query.tooltip')}
                >
                    <CodeIcon />
                </Button>
            </PopoverTrigger>
            <PopoverContent align="end" className="w-[min(36rem,90vw)] p-0">
                {sql && (
                    <SqlCodeBlock code={sql} className="border-0 [&_pre]:break-all [&_pre]:whitespace-pre-wrap">
                        <CodeBlockHeader>
                            <CodeBlockTitle>{t('tables.view_query.title')}</CodeBlockTitle>
                            <CodeBlockActions>
                                <CodeBlockCopyButton />
                            </CodeBlockActions>
                        </CodeBlockHeader>
                    </SqlCodeBlock>
                )}
            </PopoverContent>
        </Popover>
    );
}
