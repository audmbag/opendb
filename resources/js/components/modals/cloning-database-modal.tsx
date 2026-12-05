import { useLaravelReactI18n } from 'laravel-react-i18n';
import { CopyIcon } from 'lucide-react';
import { useCallback } from 'react';
import CloningConnectionForm from '@/components/cloning/cloning-connection-form';
import Modal from '@/components/modals/modal';
import { useProjectModal } from '@/hooks/use-project-modal';

/**
 * The cloning wizard, in the place of the project's one, or over an open project: closed, it gives the project's one
 * back at its database step, or the open project, and forgets the target typed in it and the anonymisation chosen.
 */
export default function CloningDatabaseModal() {
    const { t } = useLaravelReactI18n();
    const { cloningOpen, setCloningOpen, closeCloning } = useProjectModal();

    const onOpenChange = useCallback(
        (open: boolean) => (open ? setCloningOpen(true) : closeCloning()),
        [closeCloning, setCloningOpen],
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
