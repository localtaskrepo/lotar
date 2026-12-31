<template>
  <section
    :id="helpId"
    class="filter-bar__help"
    role="region"
    tabindex="0"
    :aria-labelledby="`${helpId}-title`"
    data-testid="filter-help"
  >
    <h3 :id="`${helpId}-title`">Search filters</h3>
    <p>
      Combine search words with filters. Arrow keys navigate suggestions; Enter or Tab accepts one. Enter applies a
      typed filter. Quote values containing spaces.
    </p>
    <dl class="filter-bar__help-types">
      <div v-for="item in filterHelp" :key="item.syntax">
        <dt>
          <code>{{ item.syntax }}</code><span>{{ item.label }}</span>
        </dt>
        <dd>
          {{ item.description }}<span v-if="item.aliases"> Aliases: {{ item.aliases }}.</span>
        </dd>
      </div>
    </dl>
    <p>
      Use commas for multiple statuses, priorities, types, sprints, tags, missing fields or kinds. For multi-select
      filters, colon adds selections; <code>key=value</code> replaces them. Custom fields use
      <code>field:name=value</code> or <code>name=value</code>; quote reserved custom names, such as
      <code>field:"sprint"=inc-2</code>.
    </p>
    <p>
      Suggestions combine configured options with values from tasks loaded in the current project scope. Search text,
      assignees and custom values can also be typed directly. Unknown colon terms and quoted literals remain search
      text.
    </p>
  </section>
</template>

<script setup lang="ts">
import { GRAMMAR_KEYS } from '../../composables/useFilterGrammar'

defineProps<{ helpId: string }>()

const helpDescriptions: Record<string, string> = {
  status: 'Configured workflow statuses.',
  priority: 'Configured priorities.',
  type: 'Configured task types.',
  sprints: 'Sprint IDs; suggestions show sprint names.',
  releases:
    'A version (release:0.15 matches 0.15.x), #id, label, or none for tasks in no release; release>=0.15 compares versions.',
  project: 'Project prefixes.',
  assignee: 'Member name, @me for yourself, or __none__ for unassigned tasks.',
  parent: 'Task IDs: their children, e.g. parent:DEV-1 or parent:DEV-1,DEV-2.',
  tags: 'Existing tags, or part of a tag; tag:=ui finds the tag ui only, not guide.',
  due: 'today, soon (the next 7 days), later, or overdue (before today and not done).',
  recent: 'Days or weeks (7d, 30d, 2w): changed within that time. -recent:30d: not changed for 30 days.',
  needs: 'effort, due or both: tasks missing every listed field.',
  has: 'attachment, image, link, tag, question (unanswered), sprint (in any sprint), waiting (a status its project lists in issue.waiting_states), on_hold (one in issue.waiting_states or issue.blocked_states), open (not in a done status of its project) or bug (a type it lists in issue.bug_types): tasks carrying every listed kind.',
  agent:
    'running, queued, waiting (asks a question) or paused: tasks an agent job works on in any listed state. running includes waiting and paused jobs.',
  due_within: 'A number of days: due from today through that many days ahead.',
  effort_min: 'An effort such as 2h, 1d or 3pt: tasks with at least that much.',
  effort_max: 'An effort such as 4h, 1d or 5pt: tasks with at most that much.',
  mine: 'true: tasks assigned to you.',
}

const filterHelp = [
  ...GRAMMAR_KEYS.map((meta) => ({
    syntax: `${meta.key}:value`,
    label: meta.label,
    description: helpDescriptions[meta.key] || '',
    aliases: meta.aliases.filter((alias) => alias !== meta.key).join(', '),
  })),
  {
    syntax: '-key:value',
    label: 'Exclude',
    description:
      'A minus before any filter leaves out tasks that match it, e.g. -status:done, -tag:wip or -field:area=billing.',
    aliases: '',
  },
  {
    syntax: 'field:name=value',
    label: 'Custom field',
    description: 'A custom field name and value; known names and values are suggested.',
    aliases: '',
  },
  {
    syntax: 'q="search words"',
    label: 'Search text',
    description:
      'Plain words must all match, in any order. Quote a phrase, exclude with -word, search one field with id:, title:, name: (ID or title), subtitle:, desc:, criteria:, ref: or comment: (tag: is the tag filter), or use /regex/; small typos are forgiven. q= explicitly sets the search text.',
    aliases: '',
  },
  { syntax: 'deletion=active', label: 'Visibility', description: 'active, deleted or all.', aliases: '' },
  {
    syntax: 'archived=yes',
    label: 'Archived',
    description: 'yes (only archived), all, or no (default).',
    aliases: '',
  },
  { syntax: 'order=asc', label: 'Sort direction', description: 'asc or desc.', aliases: '' },
  {
    syntax: 'sort_by=priority',
    label: 'Sort field',
    description:
      'priority, status, effort, due-date, created, modified, assignee, reporter, title, type, project, id, tags, sprints, releases, relevance (best match first) or custom:name.',
    aliases: '',
  },
]
</script>

<style scoped>
.filter-bar__help {
  padding: 14px 16px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md);
  background: var(--color-surface);
  font-size: var(--text-sm, 0.875rem);
  max-height: min(60vh, 520px);
  overflow: auto;
}

.filter-bar__help h3 {
  margin: 0;
  font-size: inherit;
}

.filter-bar__help p {
  margin: 8px 0 0;
  color: var(--color-muted);
}

.filter-bar__help-types {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 250px), 1fr));
  gap: 12px 24px;
  margin: 16px 0;
}

.filter-bar__help dt {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 8px;
}

.filter-bar__help dt span {
  color: var(--color-muted);
  font-size: var(--text-xs, 0.75rem);
}

.filter-bar__help dd {
  margin: 4px 0 0;
  color: var(--color-muted);
}

.filter-bar__help code {
  overflow-wrap: anywhere;
}
</style>
