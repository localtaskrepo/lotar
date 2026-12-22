import { computed } from 'vue'
import { folderOfProject, projectsOfRecord, recordProjects } from '../utils/recordFolders'
import { useProjectNames } from './useProjectNames'

/** The projects of sprints and releases on a hub (DEV-1575); nothing to name on a server with one folder. */
export function useRecordProjects() {
    const { projectLabel } = useProjectNames()

    /** Whose tickets a sprint or release holds; empty on a server with one folder. */
    const projectsLabel = (key: number): string => projectsOfRecord(key).map(projectLabel).join(', ')

    /** The projects a new sprint or release can be for; empty on a server with one folder. */
    const projectOptions = computed(() => recordProjects().map((value) => ({ value, label: projectLabel(value) })))

    /** The project a create form starts with: the page's, or the first. */
    const defaultProject = (project: string): string =>
        folderOfProject(project) ? project : (recordProjects()[0] ?? '')

    return { projectsLabel, projectOptions, defaultProject }
}
