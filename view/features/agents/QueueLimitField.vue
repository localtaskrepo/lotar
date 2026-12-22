<template>
  <div class="field queue-limit" :data-testid="`queue-limit-${limitKey(limit)}`">
    <label class="field-label" :for="id">
      <span>{{ limit.label }}</span>
      <span v-if="sourceLabel" class="provenance" :class="sourceClass">{{ sourceLabel }}</span>
    </label>
    <p :id="`${id}-hint`" class="field-hint">{{ limit.hint }}</p>
    <div class="queue-limit__control">
      <UiInput
        :id="id"
        v-model="model"
        class="queue-limit__input"
        inputmode="numeric"
        autocomplete="off"
        :placeholder="String(limit.default)"
        :aria-invalid="error ? 'true' : undefined"
        :aria-describedby="[error && `${id}-error`, `${id}-hint`, `${id}-unit`].filter(Boolean).join(' ')"
        @blur="emit('validate')"
      />
      <span :id="`${id}-unit`" class="queue-limit__meta">
        <span v-if="limit.unit" class="queue-limit__unit">{{ limit.unit }}</span>
        <span class="queue-limit__default">Default {{ limit.default }}</span>
      </span>
    </div>
    <ul v-if="readings.length" class="queue-limit__readings" :aria-label="`${limit.label}: now`">
      <li v-for="reading in readings" :key="reading.name" class="reading" :class="{ 'reading--full': reading.full }">
        <span class="reading__name">{{ reading.name }}</span>
        <span class="reading__value">{{ reading.value }}</span>
        <span v-if="reading.fill !== null" class="reading__track" aria-hidden="true">
          <span class="reading__fill" :style="{ width: `${reading.fill * 100}%` }"></span>
        </span>
      </li>
    </ul>
    <p v-if="error" :id="`${id}-error`" class="field-error">{{ error }}</p>
  </div>
</template>

<script setup lang="ts">
import { useId } from 'vue'
import UiInput from '../../components/UiInput.vue'
import { limitKey, type Limit, type LimitReading } from './queueLimits'

defineProps<{
  limit: Limit
  readings: LimitReading[]
  error?: string | null
  sourceLabel?: string
  sourceClass?: string
}>()
const model = defineModel<string>({ required: true })
const emit = defineEmits<{ validate: [] }>()

const id = useId()
</script>

<style scoped>
.config-page .queue-limit {
  display: grid;
  grid-template:
    'label control readings' auto
    'hint control readings' auto
    'error error error' auto / minmax(0, 1.75fr) minmax(0, 1.05fr) minmax(0, 1fr);
  align-content: center;
  column-gap: 24px;
  row-gap: 2px;
  padding: 12px 0;
  border-top: 1px solid var(--color-border);
}

.field-label {
  grid-area: label;
  align-self: end;
}

.config-page .field-hint {
  grid-area: hint;
  font-size: 13px;
}

.config-page .field-error {
  grid-area: error;
  margin-top: 4px;
}

.queue-limit__control {
  grid-area: control;
  align-self: center;
  display: grid;
  grid-template-columns: 76px minmax(0, 1fr);
  align-items: center;
  gap: 4px 8px;
  font-size: var(--text-sm);
}

.queue-limit__input {
  text-align: right;
  font-variant-numeric: tabular-nums;
}

.queue-limit__meta {
  display: contents;
}

.queue-limit__unit {
  grid-column: 2;
}

.queue-limit__default {
  grid-column: 1 / -1;
  grid-row: 2;
  color: var(--color-muted);
  font-size: 12px;
}

.queue-limit__readings {
  grid-area: readings;
  align-self: center;
  display: grid;
  gap: 8px;
  margin: 0;
  padding: 0;
  list-style: none;
  font-size: 13px;
}

.reading {
  display: grid;
  grid-template-columns: auto minmax(0, 1fr);
  gap: 3px 12px;
}

.reading__name {
  color: var(--color-muted);
  overflow-wrap: anywhere;
}

.reading__value {
  text-align: right;
  font-variant-numeric: tabular-nums;
}

.reading--full .reading__value {
  font-weight: 600;
  color: var(--color-warning-text);
}

.reading__track {
  grid-column: 1 / -1;
  height: 4px;
  overflow: hidden;
  border-radius: 2px;
  background: var(--color-border);
}

.reading__fill {
  display: block;
  height: 100%;
  background: var(--color-accent);
}

.reading--full .reading__fill {
  background: var(--color-warning);
}

@container (max-width: 600px) {
  .config-page .queue-limit {
    grid-template: 'label' auto 'hint' auto 'control' auto 'error' auto 'readings' auto / minmax(0, 1fr);
    row-gap: 6px;
  }

  .queue-limit__control {
    grid-template-columns: 76px minmax(0, 1fr) auto;
  }

  .queue-limit__default {
    grid-column: 3;
    grid-row: 1;
  }
}
</style>
