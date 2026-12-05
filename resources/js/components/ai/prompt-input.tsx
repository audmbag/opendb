import { useLaravelReactI18n } from 'laravel-react-i18n';
import { BrainCircuitIcon, BrainIcon, CornerDownLeftIcon, SquareIcon } from 'lucide-react';
import React, { useCallback, useState } from 'react';
import { useHotkeys } from 'react-hotkeys-hook';
import ModelSelector from '@/components/ai/model-selector';
import type { PromptInputMessage as AIPromptInputMessage } from '@/components/ai-elements/prompt-input';
import {
    PromptInput as PromptInputComponent,
    PromptInputBody,
    PromptInputFooter,
    PromptInputSubmit,
    PromptInputTextarea,
} from '@/components/ai-elements/prompt-input';
import Button from '@/components/form/button';
import Select from '@/components/form/select';
import { InputGroupAddon } from '@/components/ui/input-group';
import { PROMPT_HOTKEY_OPTIONS } from '@/lib/hotkeys';
import { cn } from '@/lib/utils';
import { useAgentSettingsStore } from '@/store/use-agent-settings-store';
import type { AgentEffort } from '@/store/use-agent-settings-store';

/**
 * The prompt of the chat, with the model and the effort of the answer. The suggestions come with the tools of the
 * agent, which they need, the attached files and the mentions of the project files with the conversations, and the
 * mode of the agent with its writes.
 */
export default function PromptInput({
    className,
    onSubmit,
    loading = false,
    onStop,
    variant = 'primary',
    ...props
}: {
    onSubmit?: (message: AIPromptInputMessage) => void;
    loading?: boolean;
    /**
     * Stop the answer being written: while loading, the submit button becomes a stop button.
     */
    onStop?: () => void;
    variant?: 'primary' | 'secondary';
} & Omit<React.ComponentProps<'div'>, 'children' | 'onSubmit'>) {
    const { t } = useLaravelReactI18n();
    const isCompact = variant === 'secondary';

    const effort = useAgentSettingsStore((state) => state.effort);
    const setEffort = useAgentSettingsStore((state) => state.setEffort);
    const hasSelectedModel = useAgentSettingsStore((state) => state.selectedModel !== null);

    useHotkeys('mod+shift+d', () => setEffort(effort === 'default' ? 'high' : 'default'), PROMPT_HOTKEY_OPTIONS, [
        effort,
        setEffort,
    ]);

    const [prompt, setPrompt] = useState('');
    const toolbarControlSize = isCompact ? 'xs' : undefined;

    const handleSubmitPromptMessage = useCallback(
        (message: AIPromptInputMessage) => {
            setPrompt('');

            onSubmit?.(message);
        },
        [onSubmit],
    );

    const submitButton =
        loading && onStop ? (
            <Button
                tooltip={t('ai.prompt.stop')}
                aria-label={t('ai.prompt.stop')}
                icon={SquareIcon}
                className={cn('size-10 rounded-full [&_svg]:fill-current', {
                    'size-8 rounded-lg': isCompact,
                })}
                onClick={onStop}
                size="sm"
            />
        ) : (
            <PromptInputSubmit asChild>
                <Button
                    tooltip={hasSelectedModel ? [t('ai.prompt.send'), ['⏎']] : t('ai.prompt.select_model')}
                    icon={CornerDownLeftIcon}
                    className={cn('size-10 rounded-full', {
                        'size-8 rounded-lg': isCompact,
                    })}
                    disabled={!prompt || loading || !hasSelectedModel}
                    processing={loading}
                    size="sm"
                />
            </PromptInputSubmit>
        );

    return (
        <div className={cn('flex w-full max-w-4xl flex-col', className)} {...props}>
            <PromptInputComponent
                onSubmit={handleSubmitPromptMessage}
                className={cn(
                    'relative z-20 *:data-[slot=input-group]:rounded-b-4xl *:data-[slot=input-group]:bg-background *:data-[slot=input-group]:p-0 dark:*:data-[slot=input-group]:bg-background',
                    {
                        '*:data-[slot=input-group]:rounded-t-2xl': variant === 'primary',
                        '*:data-[slot=input-group]:h-auto *:data-[slot=input-group]:flex-wrap *:data-[slot=input-group]:rounded-t-xl *:data-[slot=input-group]:rounded-b-xl':
                            isCompact,
                    },
                )}
            >
                <PromptInputBody>
                    <PromptInputTextarea
                        className={cn(
                            'border-none shadow-none focus-visible:ring-0',
                            isCompact ? 'min-h-12 min-w-0 grow basis-1/2 py-3.5' : 'min-h-15 py-4',
                        )}
                        placeholder={t('ai.prompt.placeholder_without_mentions')}
                        value={prompt}
                        onChange={(event) => setPrompt(event.target.value)}
                        disabled={loading}
                    />
                </PromptInputBody>
                {isCompact ? (
                    <InputGroupAddon align="inline-end" className="self-end py-2 pr-2 has-[>button]:mr-0">
                        {submitButton}
                    </InputGroupAddon>
                ) : (
                    <PromptInputFooter className="justify-end p-2 pt-0">{submitButton}</PromptInputFooter>
                )}
            </PromptInputComponent>
            <div
                className={cn('flex items-center justify-end gap-2 pb-2', {
                    '-mt-6 rounded-b-lg border border-t-0 border-border bg-sidebar px-2 pt-8': !isCompact,
                    'pt-2': isCompact,
                })}
            >
                <ModelSelector size={toolbarControlSize} />
                <Select
                    optionsLabel={t('ai.prompt.effort')}
                    value={effort}
                    onValueChange={(value) => setEffort(value as AgentEffort)}
                    position={isCompact ? 'popper' : 'item-aligned'}
                    button
                    size={toolbarControlSize}
                    tooltip={[t('shortcuts.effort'), ['Ctrl', 'Shift', 'D']]}
                    items={[
                        {
                            label: t('ai.efforts.default'),
                            value: 'default',
                            icon: BrainIcon,
                        },
                        {
                            label: t('ai.efforts.high'),
                            value: 'high',
                            icon: BrainCircuitIcon,
                        },
                    ]}
                />
            </div>
        </div>
    );
}
