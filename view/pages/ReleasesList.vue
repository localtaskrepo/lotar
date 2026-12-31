<template>
  <section class="col releases-page" style="gap: 16px">
    <PageHeader reload-label="Refresh releases" :reloading="busy" @reload="refresh">
      <template #title>
        Releases
        <span v-if="project" class="muted app-page-header__project" :title="projectLabel(project)"
          >— {{ projectName(project) }}</span
        >
      </template>
      <template #toolbar>
        <UiSelect
          v-if="projects.length > 1 || project"
          :model-value="project"
          aria-label="Project"
          data-testid="release-project"
          @update:model-value="setProject"
        >
          <option value="">All projects</option>
          <option v-for="item in projects" :key="item.prefix" :value="item.prefix">
            {{ formatProjectLabel(item) }}
          </option>
        </UiSelect>
        <UiButton class="releases-create" type="button" data-testid="release-create" @click="openCreate">
          <IconGlyph name="plus" aria-hidden="true" />
          <span>Release</span>
        </UiButton>
      </template>
    </PageHeader>

    <div v-if="releases.length" class="releases-filters" role="search" aria-label="Find releases and tickets">
      <UiInput
        :model-value="search"
        type="search"
        class="releases-filters__search"
        placeholder="Search version, label, notes, ticket ID or title"
        aria-label="Search releases and tickets"
        data-testid="release-search"
        @update:model-value="setSearch"
      />
      <UiSelect
        :model-value="stateFilter"
        aria-label="Release status"
        data-testid="release-state-filter"
        @update:model-value="setStateFilter"
      >
        <option value="">All releases</option>
        <option value="planned">Planned</option>
        <option value="released">Released</option>
        <option value="overdue">Overdue</option>
      </UiSelect>
    </div>

    <ReleaseBulkBar :board="board" />

    <UiLoader v-if="!initialized" size="md" />

    <div v-else-if="loadError && !releases.length" class="card releases-error" role="alert">
      <span>Could not load releases: {{ loadError }}</span>
      <UiButton variant="ghost" type="button" :disabled="busy" @click="refresh">Retry</UiButton>
    </div>

    <template v-else>
      <div v-if="loadError" class="card releases-error" role="alert">
        <span>Refresh failed: {{ loadError }}</span>
        <UiButton variant="ghost" type="button" :disabled="busy" @click="refresh">Retry</UiButton>
      </div>
      <div v-if="found.error" class="card releases-error" role="alert" data-testid="release-search-error">
        <span>Could not search the tickets: {{ found.error }}</span>
        <UiButton variant="ghost" type="button" aria-label="Retry search" :disabled="searchPending" @click="retrySearch"
          >Retry</UiButton
        >
      </div>

      <UiEmptyState
        v-if="!releases.length"
        title="No releases yet"
        description="Create a release to plan which tickets ship in which version."
        primary-label="Create release"
        @primary="openCreate"
      />

      <div v-else-if="!visibleReleases.length" class="card releases-no-match" role="status">
        <span>{{ noMatchText }}</span>
        <UiButton variant="ghost" type="button" data-testid="release-clear-filters" @click="clearFilters">
          Clear filters
        </UiButton>
      </div>

      <ReleaseGroup v-for="release in plannedReleases" :key="release.id" :board="board" :release="release" />
      <ReleaseBacklogSection :board="board" />
      <UiCard v-if="pastReleases.length" data-testid="release-released">
        <h2 class="releases-past">
          Released <span class="muted">{{ pastReleases.length }}</span>
        </h2>
        <ReleaseGroup v-for="release in pastReleases" :key="release.id" :board="board" :release="release" />
      </UiCard>
    </template>

    <ReleaseFormDialog :state="dialogs" />
    <ReleaseDeleteDialog :state="dialogs" />
  </section>
</template>

<script setup lang="ts">
import { computed, onMounted } from 'vue'
import IconGlyph from '../components/IconGlyph.vue'
import PageHeader from '../components/PageHeader.vue'
import ReleaseBacklogSection from '../components/releases/ReleaseBacklogSection.vue'
import ReleaseBulkBar from '../components/releases/ReleaseBulkBar.vue'
import ReleaseDeleteDialog from '../components/releases/ReleaseDeleteDialog.vue'
import ReleaseFormDialog from '../components/releases/ReleaseFormDialog.vue'
import ReleaseGroup from '../components/releases/ReleaseGroup.vue'
import UiButton from '../components/UiButton.vue'
import UiCard from '../components/UiCard.vue'
import UiEmptyState from '../components/UiEmptyState.vue'
import UiInput from '../components/UiInput.vue'
import UiLoader from '../components/UiLoader.vue'
import UiSelect from '../components/UiSelect.vue'
import { useReleaseBoard } from '../composables/releases/useReleaseBoard'
import { useProjectNames } from '../composables/useProjectNames'
import { useProjects } from '../composables/useProjects'
import { formatProjectLabel } from '../utils/projectLabels'

const { projects, refresh: refreshProjects } = useProjects()
const { projectName, projectLabel } = useProjectNames()

const board = useReleaseBoard()
const { dialogs, initialized, busy, loadError, refresh } = board
const { openCreate } = dialogs
const { project, search, stateFilter, releases, setProject, setSearch, setStateFilter, clearFilters } = board.filters
const { found, searchPending, retrySearch, plannedReleases, pastReleases, visibleReleases } = board.tickets

const noMatchText = computed(() => {
  if (searchPending.value) return 'Searching…'
  // The tickets were not searched: only what the releases themselves say was.
  return found.value.error ? 'No release has this in its version, label or notes.' : 'No releases match.'
})

onMounted(() => void refreshProjects())
</script>

<style scoped>
.releases-create {
  font-weight: 600;
  gap: var(--space-2, 0.5rem);
}

.releases-filters {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
}

.releases-filters__search {
  flex: 0 1 28rem;
  min-width: 0;
}

.releases-no-match {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-2, 0.5rem);
  padding: var(--space-3, 0.75rem) var(--space-4, 1rem);
}

.releases-error {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-2, 0.5rem);
  padding: var(--space-3, 0.75rem) var(--space-4, 1rem);
  border-left: 4px solid var(--color-danger);
}

.releases-past {
  margin: 0 0 8px;
  font-size: var(--text-lg, 1.125rem);
}
</style>
