import { useHttp } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { HardDriveIcon, InfoIcon, LoaderIcon } from 'lucide-react';
import { useEffect, useState } from 'react';
import CardFrame from '@/components/card-frame';
import SettingRow from '@/components/settings/setting-row';

type ApplicationInfo = {
    name: string;
    version: string;
    environment: string;
    rustVersion: string;
    laravelVersion: string;
    operatingSystem: string;
    dataDirectory: string;
    logDirectory: string;
};

const Path = ({ value }: { value: string }) => (
    <code className="rounded bg-muted px-1.5 py-0.5 text-xs select-all">{value}</code>
);

/**
 * The running application, and where it keeps its data. Emptying the cache comes with the cache of the schemas.
 */
export default function AboutSettings() {
    const { t } = useLaravelReactI18n();
    const [info, setInfo] = useState<ApplicationInfo | null>(null);

    const loader = useHttp<null, { data: ApplicationInfo }>();

    useEffect(() => {
        void loader.get('/settings/about', {
            onSuccess: (response) => setInfo(response.data),
        });
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, []);

    if (loader.processing || !info) {
        return (
            <div className="flex justify-center py-8">
                <LoaderIcon className="animate-spin" />
            </div>
        );
    }

    return (
        <div className="flex flex-col gap-4">
            <CardFrame title={info.name} description={t('settings.about.description')} icon={InfoIcon}>
                <SettingRow label={t('settings.about.version')}>{info.version}</SettingRow>
                <SettingRow label={t('settings.about.system')}>{info.operatingSystem}</SettingRow>
                <SettingRow label={t('settings.about.environment')}>{info.environment}</SettingRow>
                <SettingRow label="Rust">{info.rustVersion}</SettingRow>
                <SettingRow label="Laravel Rust">{info.laravelVersion}</SettingRow>
            </CardFrame>
            <CardFrame
                title={t('settings.about.data')}
                description={t('settings.about.data_description', { name: info.name })}
                icon={HardDriveIcon}
            >
                <SettingRow
                    label={t('settings.about.data_directory')}
                    description={t('settings.about.data_directory_description')}
                >
                    <Path value={info.dataDirectory} />
                </SettingRow>
                <SettingRow label={t('settings.about.logs')} description={t('settings.about.logs_description')}>
                    <Path value={info.logDirectory} />
                </SettingRow>
            </CardFrame>
        </div>
    );
}
