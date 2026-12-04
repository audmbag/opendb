import { useLaravelReactI18n } from 'laravel-react-i18n';
import { PaletteIcon } from 'lucide-react';
import CardFrame from '@/components/card-frame';
import ColorThemePicker from '@/components/color-theme-picker';
import Select from '@/components/form/select';
import SettingRow from '@/components/settings/setting-row';
import ThemeToggle from '@/components/theme-toggle';
import type { Locale } from '@/hooks/use-locale';
import { LOCALES, useLocale } from '@/hooks/use-locale';

const locales = LOCALES.map((locale) => ({
    label: locale.label,
    value: locale.value,
}));

/**
 * The settings of this computer only, kept by the browser. The theme of the code comes with the SQL editor.
 */
export default function GeneralSettings() {
    const { t } = useLaravelReactI18n();
    const { locale, updateLocale } = useLocale();

    return (
        <div className="flex flex-col gap-4">
            <CardFrame
                title={t('settings.general.appearance')}
                description={t('settings.general.appearance_description')}
                icon={PaletteIcon}
            >
                <SettingRow
                    label={t('settings.general.language')}
                    description={t('settings.general.language_description')}
                >
                    <Select
                        name="locale"
                        items={locales}
                        value={locale}
                        position="item-aligned"
                        onValueChange={(value) => updateLocale(value as Locale)}
                    />
                </SettingRow>
                <SettingRow label={t('settings.general.theme')} description={t('settings.general.theme_description')}>
                    <ThemeToggle />
                </SettingRow>
                <SettingRow
                    label={t('settings.general.color_theme')}
                    description={t('settings.general.color_theme_description')}
                    className="sm:flex-col sm:items-stretch"
                >
                    <ColorThemePicker />
                </SettingRow>
            </CardFrame>
        </div>
    );
}
