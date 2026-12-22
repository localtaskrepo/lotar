import { shallowRef } from 'vue'
import type { RecordFolder } from '../api/types'
import { projectOf } from './text'

/*
 * A hub lists the sprints and releases of every folder it serves, and their IDs repeat between folders (DEV-1575).
 * In the UI a record's `id` is therefore a key: its ID plus its folder's position times `SPAN`. The API client turns
 * IDs into keys and back, and sends `?folder=`. The hub's own folder is the first, so its keys equal its IDs, and so
 * does every key on a server with one folder. Tickets carry plain IDs: `taskRecordKey` finds the record they mean.
 */

/** Server IDs are 32-bit, so a key stays an exact number for over two million folders. */
const SPAN = 2 ** 32

const folders = shallowRef<RecordFolder[]>([])

/**
 * Take over the folders a list names; none on a server with one folder. A known folder keeps its position, so the
 * keys already on the page stay valid.
 */
export function setRecordFolders(next: RecordFolder[] | undefined): void {
    if (!next?.length) {
        if (folders.value.length) folders.value = []
        return
    }
    const named = new Map(next.map((entry) => [entry.folder, entry]))
    const known = folders.value.map((entry) => named.get(entry.folder) ?? { folder: entry.folder, projects: [] })
    const positions = new Set(known.map((entry) => entry.folder))
    folders.value = [...known, ...next.filter((entry) => !positions.has(entry.folder))]
}

/** Whether the lists span more than one folder. */
export const isHub = (): boolean => folders.value.length > 1

export const recordId = (key: number): number => key % SPAN

const folderAt = (key: number): RecordFolder | undefined =>
    isHub() ? folders.value[Math.floor(key / SPAN)] : undefined

/** The folder of a record, as `?folder=` takes it; undefined on a server with one folder. */
export const folderOf = (key: number): string | undefined => folderAt(key)?.folder

/** The projects whose tickets a record can hold; empty on a server with one folder. */
export const projectsOfRecord = (key: number): string[] => folderAt(key)?.projects ?? []

/** The folder that holds a project; undefined when unknown and on a server with one folder. */
export function folderOfProject(project: string | null | undefined): string | undefined {
    if (!project || !isHub()) return undefined
    return folders.value.find((entry) => entry.projects.includes(project))?.folder
}

/** Every project of the served folders; empty on a server with one folder. */
export const recordProjects = (): string[] => (isHub() ? folders.value.flatMap((entry) => entry.projects) : [])

/** The key of a record the server named with its folder. */
export function recordKey(id: number, folder: string | null | undefined): number {
    const position = folder ? folders.value.findIndex((entry) => entry.folder === folder) : -1
    return recordId(id) + Math.max(0, position) * SPAN
}

/** The key of the sprint or release a ticket means: the one in the ticket's own folder. */
export const taskRecordKey = (taskId: string, id: number): number => recordKey(id, folderOfProject(projectOf(taskId)))

/** Whether a ticket can join a record: both are in one folder. */
export const canHoldTask = (key: number, taskId: string): boolean => {
    const folder = folderOf(key)
    return folder === undefined || folder === folderOfProject(projectOf(taskId))
}

/** The one folder the tickets are in; undefined on a server with one folder, null when they span folders. */
export function folderOfTasks(taskIds: string[]): string | null | undefined {
    if (!isHub() || !taskIds.length) return undefined
    const [first, ...others] = new Set(taskIds.map((id) => folderOfProject(projectOf(id))))
    return others.length ? null : first
}

/** The records in one folder; all of them without one. */
export function recordsInFolder<T extends { id: number }>(records: T[], folder: string | null | undefined): T[] {
    return folder ? records.filter((record) => folderOf(record.id) === folder) : records
}

/** The records a project's tickets can join, under the plain IDs those tickets carry. */
export function recordsForTicket<T extends { id: number }>(records: T[], project: string | null | undefined): T[] {
    const folder = folderOfProject(project)
    if (!folder) return records
    return recordsInFolder(records, folder).map((record) => ({ ...record, id: recordId(record.id) }))
}
