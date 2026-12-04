import { useLaravelReactI18n } from 'laravel-react-i18n';
import React, { useCallback, useState } from 'react';
import Input from '@/components/form/input';

type Props = {
    onlyFolders?: boolean;
    targetFileExtensions?: string[];
    onChange?: (value: string) => void;
    value?: string;
    defaultValue?: string;
} & Omit<React.ComponentPropsWithoutRef<typeof Input>, 'button' | 'label' | 'onChange' | 'value' | 'defaultValue'>;

/**
 * The path of a file or a folder. Its browse button comes back with the file explorer: until then, the path is typed.
 */
export default function InputFile({
    onlyFolders,
    targetFileExtensions: _targetFileExtensions,
    value: controlledValue,
    defaultValue,
    onChange,
    placeholder,
    ...props
}: Props) {
    const { t } = useLaravelReactI18n();
    const [isControlled] = useState(() => controlledValue !== undefined);
    const [internalValue, setInternalValue] = useState(defaultValue ?? '');

    const value = isControlled ? (controlledValue as string) : internalValue;

    const updateValue = useCallback(
        (newValue: string) => {
            if (!isControlled) {
                setInternalValue(newValue);
            }

            onChange?.(newValue);
        },
        [isControlled, onChange],
    );

    const selectLabel = onlyFolders ? t('files.select_folder') : t('files.select_file');

    return (
        <Input
            {...props}
            label={selectLabel}
            placeholder={placeholder || selectLabel}
            value={value}
            onChange={(e) => updateValue(e.target.value)}
        />
    );
}
