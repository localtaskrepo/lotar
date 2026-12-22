<template>
  <ConfigGroup
    :id="QUEUE_LIMITS_ID"
    ref="card"
    class="queue-limits"
    title="Queue limits"
    description="When new agent jobs wait. For all projects on this machine; changes apply right away, without a restart."
    data-testid="config-queue-limits"
  >
    <div v-if="error" class="queue-limits__error" role="alert" data-testid="queue-limits-error">
      <span>Couldn't load all current readings: {{ error }}</span>
      <UiButton type="button" :disabled="loading" @click="load">Retry</UiButton>
    </div>

    <section v-for="group in groups" :key="group.id" class="queue-limits__group" :aria-labelledby="headingId(group.id)">
      <h4 :id="headingId(group.id)" class="cfg-group-heading">{{ group.title }}</h4>
      <p class="queue-limits__note">{{ group.description }}</p>
      <div v-if="group.id === 'agent_memory_gate'" class="cfg-toggles queue-limits__switch">
        <ConfigToggleField
          v-model="memoryEnabled"
          label="Watch memory and load"
          :is-global="true"
          :description="memoryDescription"
          :disabled="memoryUnknown"
          :source-label="provenanceLabel(sourceFor(MEMORY_ENABLED))"
          :source-class="provenanceClass(sourceFor(MEMORY_ENABLED))"
        />
        <UiButton
          v-if="form.queueMemoryEnabled !== 'inherit'"
          type="button"
          variant="ghost"
          class="queue-limits__unset"
          aria-label="Use the default for Watch memory and load"
          @click="form.queueMemoryEnabled = 'inherit'"
          >Use default</UiButton
        >
      </div>
      <QueueLimitField
        v-for="limit in group.limits"
        :key="limit.field"
        v-model="form[limit.field]"
        :limit="limit"
        :readings="limitReadings(limit, limitValue(globalEffective, limit), readings)"
        :error="errors[limitKey(limit)]"
        :source-label="provenanceLabel(sourceFor(limitKey(limit)))"
        :source-class="provenanceClass(sourceFor(limitKey(limit)))"
        @validate="emit('validate', limitKey(limit))"
      />
    </section>

    <section v-if="hasMachine" class="queue-limits__group" :aria-labelledby="headingId('planner')">
      <h4 :id="headingId('planner')" class="cfg-group-heading queue-limits__heading">
        Budget planner
        <span
          v-if="provenanceLabel(sourceFor('agent_planner'))"
          class="provenance"
          :class="provenanceClass(sourceFor('agent_planner'))"
          >{{ provenanceLabel(sourceFor('agent_planner')) }}</span
        >
      </h4>
      <p class="queue-limits__note">Starts waiting tickets so a provider's usage is spent by its reset.</p>
      <QueuePlannerFields
        v-model="form.queuePlanner"
        :readings="readings"
        :configured="Object.keys(globalEffective?.agent_providers || {})"
        :invalid="Boolean(errors.agent_planner)"
        @validate="emit('validate', 'agent_planner')"
      />
    </section>
  </ConfigGroup>
</template>

<script setup lang="ts">
import { computed, onMounted, ref, useId, watch } from 'vue'
import ConfigGroup from '../../components/ConfigGroup.vue'
import ConfigToggleField from '../../components/ConfigToggleField.vue'
import UiButton from '../../components/UiButton.vue'
import type { ToggleValue } from '../../composables/useConfigForm'
import type { ConfigSectionProps } from '../registry'
import { hasAgentFeature } from './capabilities'
import QueueLimitField from './QueueLimitField.vue'
import QueuePlannerFields from './QueuePlannerFields.vue'
import { LIMIT_GROUPS, limitKey, limitReadings, limitValue, QUEUE_LIMITS_ID } from './queueLimits'
import { useQueueReadings } from './useQueueReadings'

// The queue's limits with what they are compared with now (DEV-1595).
const { form, active, errors, globalEffective, sourceFor, provenanceLabel, provenanceClass } =
  defineProps<Omit<ConfigSectionProps, 'isGlobal' | 'toggleSelectOptions'>>()
const emit = defineEmits<{ (e: 'validate', field: string): void }>()

const MEMORY_ENABLED = 'agent_memory_gate_enabled'

const uid = useId()
const headingId = (id: string) => `${uid}-${id}`
const card = ref<InstanceType<typeof ConfigGroup> | null>(null)

// A build without the machine's gates has no planner either.
const hasMachine = computed(() => hasAgentFeature('holds'))
const groups = computed(() =>
  LIMIT_GROUPS.filter((group) => hasMachine.value || !['agent_memory_gate', 'agent_disk_gate'].includes(group.id)),
)

const { readings, error, loading, load } = useQueueReadings(() => active)
// A saved limit changes what the readings count.
watch(
  () => globalEffective,
  () => active && void load(),
)

// Unset, the switch shows what the system's default is here.
const gateRuns = computed(() => readings.value.feed?.machine.memory.enabled)
const memoryEnabled = computed<ToggleValue>({
  get: () => (form.queueMemoryEnabled === 'inherit' ? (gateRuns.value ? 'true' : 'false') : form.queueMemoryEnabled),
  set: (value) => (form.queueMemoryEnabled = value),
})
const memoryUnknown = computed(
  () => form.queueMemoryEnabled === 'inherit' && gateRuns.value === undefined && !error.value,
)
const memoryDescription = computed(() =>
  form.queueMemoryEnabled === 'inherit' && sourceFor(MEMORY_ENABLED) === 'global'
    ? 'Back to the default once saved: on on macOS, off elsewhere.'
    : 'Default: on on macOS, off elsewhere.',
)

onMounted(() => {
  if (window.location.hash === `#${QUEUE_LIMITS_ID}`) (card.value?.$el as HTMLElement | undefined)?.scrollIntoView?.()
})
</script>

<style scoped>
/* As far from the card above as two sections' cards are. */
.queue-limits {
  margin-top: 16px;
}

.queue-limits__error {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px 12px;
  font-size: 13px;
  color: var(--color-danger-strong);
}

.queue-limits__group {
  display: flex;
  flex-direction: column;
}

.queue-limits__group + .queue-limits__group {
  margin-top: 14px;
}

.queue-limits__heading {
  display: flex;
  align-items: center;
  gap: 8px;
}

.queue-limits__note {
  margin: 4px 0 12px;
  font-size: 13px;
  color: var(--color-muted);
}

.queue-limits__switch {
  position: relative;
  margin-bottom: 12px;
}

.queue-limits__unset {
  align-self: flex-start;
  margin: 0 0 10px 8px;
}
</style>
