import { router, usePage } from '@inertiajs/react';
import React, { createContext, useCallback, useContext, useState } from 'react';
import { useCloningStore } from '@/components/cloning/cloning-store';
import { useTempProjectStore } from '@/store/use-project-store';
import type { Project } from '@/types/models/project';
import { usePrivileges } from '@/hooks/use-privileges';

type ProjectModalContextType = {
    open: boolean;
    setOpen: (open: boolean, step?: number) => void;
    step: number;
    setStep: (step: number | ((prev: number) => number)) => void;
    /** The cloning wizard, which takes the place of the project's one. */
    cloningOpen: boolean;
    setCloningOpen: (open: boolean) => void;
    /** Whether the wizard clones a project already open, rather than the one being created. */
    cloningFromProject: boolean;
    /** Open the cloning wizard on the database of an open project: the clone becomes a new project. */
    cloneProject: (project: Project) => void;
    /** Close the cloning wizard: back to the creation of the project, or to the open project. */
    closeCloning: () => void;
};

const ProjectModalContext = createContext<ProjectModalContextType>({
    open: false,
    setOpen: () => null,
    setStep: () => null,
    step: 1,
    cloningOpen: false,
    setCloningOpen: () => null,
    cloningFromProject: false,
    cloneProject: () => null,
    closeCloning: () => null,
});

export const useProjectModal = () => {
    const context = useContext(ProjectModalContext);

    if (!context) {
        throw new Error('useProjectModal must be used within a ProjectModalProvider');
    }

    return context;
};

/**
 * A creation asked from a page of a project, where there is no creation modal: the home page opens it once loaded.
 * Kept outside of React, since the layout of the home page replaces the one of the project.
 */
let isCreationPending = false;

/**
 * Opens the creation of a project from anywhere: on the home page directly, from the others once back on it.
 */
export const useCreateProject = () => {
    const { setOpen } = useProjectModal();
    const { component } = usePage();
    const canCreate = usePrivileges().can('create_project');

    return useCallback(() => {
        if (!canCreate) {
            return;
        }

        if (component === 'home') {
            setOpen(true);

            return;
        }

        isCreationPending = true;
        router.visit('/', {
            onFinish: () => {
                isCreationPending = false;
            },
        });
    }, [canCreate, component, setOpen]);
};

export const ProjectModalProvider = ({ children }: { children: React.ReactNode }) => {
    const [open, _setOpen_] = useState(() => isCreationPending);
    const [step, setStep] = useState(1);
    const [cloningOpen, setCloningOpen] = useState(false);
    const [cloningFromProject, setCloningFromProject] = useState(false);

    const setOpen = useCallback((open: boolean, step: number = 1) => {
        _setOpen_(open);
        setStep(step);
    }, []);

    // The wizard reads its source from the store of the project being created: the open project takes its place.
    const cloneProject = useCallback((project: Project) => {
        const store = useTempProjectStore.getState();

        store.clear();
        useCloningStore.getState().clear();
        store.fill({ id: project.id, name: project.name, path: project.path, description: project.description });

        if (project.driver_config) {
            store.setDriverConfig(project.driver_config);
        }

        setCloningFromProject(true);
        setCloningOpen(true);
    }, []);

    const closeCloning = useCallback(() => {
        setCloningOpen(false);
        useTempProjectStore.getState().setCloningDriverConfig(null);
        useCloningStore.getState().clear();

        if (cloningFromProject) {
            setCloningFromProject(false);
            useTempProjectStore.getState().clear();
        } else {
            setOpen(true, 2);
        }
    }, [cloningFromProject, setOpen]);

    return (
        <ProjectModalContext.Provider
            value={{
                open,
                setOpen,
                step,
                setStep,
                cloningOpen,
                setCloningOpen,
                cloningFromProject,
                cloneProject,
                closeCloning,
            }}
        >
            {children}
        </ProjectModalContext.Provider>
    );
};
