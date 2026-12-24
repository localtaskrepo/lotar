<template>
  <AgentCard title="Issues" :note="complete ? `${issues.length}` : ''" data-testid="agent-issues">
    <template v-for="source in sources" :key="source.what">
      <AgentReadError
        v-if="source.state === 'failed'"
        :what="source.what"
        :error="source.error"
        :loading="source.loading"
        @retry="source.retry()"
      />
    </template>
    <ul v-if="shown.length" :id="listId" class="issues__rows">
      <li
        v-for="issue in shown"
        :key="issue.key"
        class="issue"
        data-testid="agent-issue"
        :data-kind="issue.kind"
        :data-issue="issue.key"
      >
        <span class="issue__kind" :class="{ 'issue__kind--severe': issue.severe }"
          ><span aria-hidden="true">{{ issue.severe ? '✕' : '!' }}</span
          >{{ ' ' }}{{ issue.word }}</span
        >
        <span class="issue__text"
          >{{ issue.text }}<small v-if="issue.detail" class="issue__detail">{{ ' ' }}· {{ issue.detail }}</small></span
        >
        <a
          v-if="issue.target.to === 'job' && issue.target.href"
          class="agent-link"
          data-testid="agent-issue-link"
          :href="jobPath(issue.target.href)"
          :aria-label="`${issue.link}: ${issue.text}`"
          @click="follow($event, issue.target)"
          >{{ issue.link }}</a
        >
        <button
          v-else
          type="button"
          class="agent-link"
          data-testid="agent-issue-link"
          :aria-label="`${issue.link}: ${issue.text}`"
          @click="emit('open', issue.target)"
        >
          {{ issue.link }}
        </button>
      </li>
    </ul>
    <button
      v-if="issues.length > SHOWN"
      type="button"
      class="agent-link issues__more"
      data-testid="agent-issues-toggle"
      :aria-expanded="showAll"
      :aria-controls="listId"
      @click="showAll = !showAll"
    >
      {{ showAll ? 'Show fewer issues' : `Show all ${issues.length} issues` }}
    </button>
    <p v-if="reading" class="issues__empty">{{ issues.length ? `Still reading ${reading}…` : 'Loading…' }}</p>
    <p v-else-if="complete && !issues.length" class="issues__empty">No issues</p>
  </AgentCard>
</template>

<script setup lang="ts">
import { computed, ref, useId } from 'vue'
import AgentCard from './AgentCard.vue'
import AgentReadError from './AgentReadError.vue'
import type { AgentIssue, IssueTarget } from './agentIssues'
import { isPlainClick, jobPath } from './agentStatus'

/** One read the issues come from. */
export interface IssueSource {
  /** As the error names it: "the queue". */
  what: string
  state: 'reading' | 'read' | 'failed'
  error: string
  loading: boolean
  retry: () => void
}

const props = defineProps<{ issues: AgentIssue[]; sources: IssueSource[] }>()
const emit = defineEmits<{ open: [target: IssueTarget] }>()

// The worst ones; the rest are a click away, so Performance stays in the first screen.
const SHOWN = 7
const showAll = ref(false)
const listId = useId()
const shown = computed(() => (showAll.value ? props.issues : props.issues.slice(0, SHOWN)))
// "No issues" and a count need every source's answer.
const complete = computed(() => props.sources.every((source) => source.state === 'read'))
const reading = computed(() =>
  props.sources
    .filter((source) => source.state === 'reading')
    .map((source) => source.what)
    .join(' and '),
)

function follow(event: MouseEvent, target: IssueTarget) {
  if (!isPlainClick(event)) return
  event.preventDefault()
  emit('open', target)
}
</script>

<style scoped src="./agentLink.css"></style>
<style scoped>
.issues__rows {
  margin: 0;
  padding: 0;
  list-style: none;
}

.issue {
  display: grid;
  grid-template-columns: 68px minmax(0, 1fr) auto;
  align-items: baseline;
  gap: 8px;
  padding: 5px 0;
  border-top: 1px solid var(--color-border);
}

.issue__kind {
  font-size: 12px;
  font-weight: 600;
  white-space: nowrap;
  color: color-mix(in srgb, var(--color-warning) 60%, var(--color-fg));
}

.issue__kind--severe {
  color: var(--color-danger-strong);
}

.issue__text {
  overflow-wrap: anywhere;
}

.issue__detail {
  font-size: 12px;
  color: var(--color-muted);
}

.issues__more {
  align-self: flex-start;
  padding-top: 4px;
}

.issues__empty {
  margin: 0;
  color: var(--color-muted);
}
</style>
