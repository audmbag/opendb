import { useLaravelReactI18n } from 'laravel-react-i18n';
import { CopyIcon } from 'lucide-react';
import { useCallback } from 'react';
import CloningConnectionForm from '@/components/cloning/cloning-connection-form';
import { useCloningStore } from '@/components/cloning/cloning-store';
import Modal from '@/components/modals/modal';
import { useProjectModal } from '@/hooks/use-project-modal';
import { useTempProjectStore } from '@/store/use-project-store';

/**
 * The cloning wizard, in the place of the project's one: closed, it gives the project's one back at its database step,
 * and forgets the target typed in it and the anonymisation chosen.
 */
export default function CloningDatabaseModal() {
    const { t } = useLaravelReactI18n();
    const { cloningOpen, setCloningOpen, setOpen } = useProjectModal();
    const setCloningDriverConfig = useTempProjectStore((state) => state.setCloningDriverConfig);
    const clearAnonymisation = useCloningStore((state) => state.clear);

    const onOpenChange = useCallback(
        (open: boolean) => {
            setCloningOpen(open);

            if (!open) {
                setOpen(true, 2);
                setCloningDriverConfig(null);
                clearAnonymisation();
            }
        },
        [clearAnonymisation, setCloningDriverConfig, setCloningOpen, setOpen],
    );

    return (
        <Modal
            showHeader
            scrollable
            className="h-auto"
            open={cloningOpen}
            onOpenChange={onOpenChange}
            title={t('cloning.ui.clone_connection')}
            description={t('cloning.ui.clone_connection_description')}
            icon={CopyIcon}
        >
            {cloningOpen && <CloningConnectionForm />}
        </Modal>
    );
}
