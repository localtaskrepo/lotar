import { computed, ref, watch } from 'vue'
import { featureNavTabs, insertAfter, type FeatureNavTab, type IconName } from '../features/registry'
import { storageGetJson, storageSetJson } from '../utils/storage'

const STORAGE_KEY = 'lotar.preferences.hiddenTabs'

export interface NavTabDefinition {
    label: string
    path: string
    /** Sidebar group and icon of a feature's tab; the app knows its own. */
    group?: string
    icon?: IconName
}

const CORE_TABS: NavTabDefinition[] = [
    { label: 'Tasks', path: '/' },
    { label: 'Sprints', path: '/sprints' },
    { label: 'Releases', path: '/releases' },
    { label: 'Boards', path: '/boards' },
    { label: 'Calendar', path: '/calendar' },
    { label: 'Dependencies', path: '/dependencies' },
    { label: 'Insights', path: '/insights' },
    { label: 'Automations', path: '/automations' },
    { label: 'Sync', path: '/sync' },
    { label: 'Scan', path: '/scan' },
    { label: 'Config', path: '/config' },
]

/** All main tabs, in nav order, with those the registered features add. */
export const navTabs = computed(() =>
    insertAfter<NavTabDefinition, FeatureNavTab>(
        CORE_TABS,
        featureNavTabs.value,
        (tab, added) => tab.path === added.after,
    ),
)

/** Tabs that cannot be hidden (the preferences UI itself must stay reachable). */
const ALWAYS_VISIBLE = new Set(['/preferences'])

function readHidden(): Set<string> {
    const parsed = storageGetJson(STORAGE_KEY)
    if (!Array.isArray(parsed)) return new Set()
    return new Set(parsed.filter((p): p is string => typeof p === 'string'))
}

const hiddenTabs = ref<Set<string>>(readHidden())

watch(
    hiddenTabs,
    (value) => {
        storageSetJson(STORAGE_KEY, Array.from(value))
    },
    { deep: true },
)

export function useNavTabs() {
    const visibleTabs = computed(() => navTabs.value.filter((tab) => !hiddenTabs.value.has(tab.path)))

    function isTabVisible(path: string): boolean {
        return ALWAYS_VISIBLE.has(path) || !hiddenTabs.value.has(path)
    }

    function setTabHidden(path: string, hidden: boolean) {
        if (ALWAYS_VISIBLE.has(path)) return
        const next = new Set(hiddenTabs.value)
        if (hidden) next.add(path)
        else next.delete(path)
        hiddenTabs.value = next
    }

    function toggleTab(path: string) {
        setTabHidden(path, !hiddenTabs.value.has(path))
    }

    return { visibleTabs, isTabVisible, setTabHidden, toggleTab, hiddenTabs }
}
