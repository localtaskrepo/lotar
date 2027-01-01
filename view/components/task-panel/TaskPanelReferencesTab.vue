<template>
  <div ref="rootRef" class="task-panel__tab-panel">
    <div class="task-panel__tab-actions">
      <UiButton
        v-if="mode === 'edit' && !readOnly"
        class="task-panel__tab-action"
        variant="ghost"
        icon-only
        type="button"
        data-testid="references-add"
        aria-label="Add reference"
        title="Add reference"
        :disabled="!taskId"
        @click="openAddReferenceDialog"
      >
        <IconGlyph name="plus" aria-hidden="true" />
      </UiButton>
      <ReloadButton
        class="task-panel__tab-action"
        variant="ghost"
        :disabled="mode !== 'edit'"
        label="Reload references"
        title="Reload references"
        @click="$emit('reload')"
      />
    </div>
    <template v-if="mode === 'edit'">
      <div class="task-panel__references" role="region" aria-label="Task references">
        <p v-if="!references.length" class="muted">No references yet</p>
        <ul v-else class="task-panel__references-list">
          <li
            v-for="(reference, index) in references"
            :key="referenceStableKey(reference) || index"
            :class="[
              'task-panel__reference-item',
              { 'task-panel__reference-item--interactive': !!referencePreviewKey(reference) },
            ]"
            :tabindex="referencePreviewKey(reference) ? 0 : undefined"
            @mouseenter="handleReferenceEnter(referencePreviewKey(reference), $event)"
            @mouseleave="handleReferenceLeave(referencePreviewKey(reference))"
            @focus="handleReferenceEnter(referencePreviewKey(reference), $event)"
            @blur="handleReferenceLeave(referencePreviewKey(reference))"
          >
            <span
              class="task-panel__reference-kind"
              :title="
                reference.attachment
                  ? 'Attachment reference'
                  : reference.file
                    ? 'Repository file reference'
                    : reference.link
                      ? 'Link reference'
                      : reference.github
                        ? 'GitHub reference'
                        : reference.jira
                          ? 'Jira reference'
                          : reference.code
                            ? 'Code reference'
                            : 'Reference'
              "
              aria-hidden="true"
            >
              <IconGlyph :name="referenceIcon(reference)" />
            </span>
            <a
              v-if="reference.link && linkHref(reference.link)"
              class="task-panel__reference-link"
              :href="linkHref(reference.link)"
              target="_blank"
              rel="noreferrer"
            >
              {{ reference.link }}
            </a>
            <span v-else-if="reference.link" class="task-panel__reference-text">{{ reference.link }}</span>
            <a
              v-else-if="reference.attachment"
              class="task-panel__reference-link"
              :href="attachmentUrl(reference.attachment)"
              target="_blank"
              rel="noopener"
              :title="attachmentHoverTitle(reference.attachment)"
            >
              {{ attachmentDisplayName(reference.attachment) }}
            </a>
            <a
              v-else-if="reference.file"
              class="task-panel__reference-link"
              :href="fileHref(referenceLocation(reference.file))"
              :title="`Repository file: ${reference.file}`"
              @click="openReferenceFile($event, reference.file)"
            >
              {{ reference.file }}
            </a>
            <a
              v-else-if="reference.github && referenceLink(reference)"
              class="task-panel__reference-text"
              :href="referenceLink(reference)"
              target="_blank"
              rel="noreferrer noopener"
            >
              {{ reference.github }}
            </a>
            <span v-else-if="reference.github" class="task-panel__reference-text">
              {{ reference.github }}
            </span>
            <a
              v-else-if="reference.jira && referenceLink(reference)"
              class="task-panel__reference-text"
              :href="referenceLink(reference)"
              target="_blank"
              rel="noreferrer noopener"
            >
              {{ reference.jira }}
            </a>
            <span v-else-if="reference.jira" class="task-panel__reference-text">
              {{ reference.jira }}
            </span>
            <a
              v-else-if="reference.code"
              class="task-panel__reference-text"
              :href="fileHref(referenceLocation(reference.code))"
              @click="openReferenceFile($event, reference.code)"
            >
              {{ reference.code }}
            </a>
            <span v-else class="task-panel__reference-text muted" aria-hidden="true">—</span>

            <UiButton
              v-if="!readOnly"
              class="task-panel__reference-remove"
              variant="ghost"
              icon-only
              type="button"
              :aria-label="removeLabel(reference)"
              :title="removeLabel(reference)"
              :disabled="!taskId || removingReferenceKey === referenceStableKey(reference)"
              @click.prevent.stop="removeReference(reference)"
            >
              <IconGlyph name="close" aria-hidden="true" />
            </UiButton>
          </li>
        </ul>
      </div>
      <!-- In the panel, which keeps focus and the pointer inside itself. -->
      <Teleport :to="previewTarget">
        <Transition name="fade">
          <div
            v-if="hoveredReferenceCode"
            class="task-panel__reference-preview"
            :style="hoveredReferenceStyle"
            role="dialog"
            aria-live="polite"
            @mouseenter="handleReferencePreviewEnter(hoveredReferenceCode)"
            @mouseleave="handleReferencePreviewLeave(hoveredReferenceCode)"
            :ref="setPreviewElement"
          >
            <div class="task-panel__reference-meta">
              <strong>{{ previewTitle }}</strong>
              <span v-if="hoveredReferenceSnippet">
                Lines {{ hoveredReferenceSnippet.start_line }}–{{ hoveredReferenceSnippet.end_line }}
              </span>
            </div>
            <UiLoader v-if="hoveredReferenceLoading" size="sm">Loading reference…</UiLoader>
            <template v-else-if="hoveredReferenceSnippet">
              <div class="task-panel__reference-actions" v-if="hoveredReferenceCanExpand">
                <UiButton
                  v-if="hoveredReferenceCanExpandBefore"
                  variant="ghost"
                  type="button"
                  @click="expandReference('before')"
                >
                  Show earlier lines
                </UiButton>
                <UiButton
                  v-if="hoveredReferenceCanExpandAfter"
                  variant="ghost"
                  type="button"
                  @click="expandReference('after')"
                >
                  Show later lines
                </UiButton>
              </div>
              <!-- Below the buttons, so the one that failed stays under the pointer for a retry. -->
              <p v-if="hoveredReferenceError" class="task-panel__reference-error">
                {{ hoveredReferenceError }}
              </p>
              <div class="task-panel__reference-snippet">
                <div
                  v-for="line in hoveredReferenceSnippet.lines"
                  :key="line.number"
                  class="task-panel__reference-line"
                  :class="{
                    'task-panel__reference-line--highlight': isReferenceLineHighlighted(
                      hoveredReferenceCode,
                      line.number,
                    ),
                  }"
                >
                  <span class="task-panel__reference-line-number">{{ line.number }}</span>
                  <span class="task-panel__reference-line-text">{{ line.text }}</span>
                </div>
              </div>
            </template>
            <p v-else-if="hoveredReferenceError" class="task-panel__reference-error">
              {{ hoveredReferenceError }}
            </p>
            <p v-else class="muted">No snippet preview available.</p>
          </div>
        </Transition>
      </Teleport>

      <Teleport to="body">
        <div
          v-if="addReferenceDialogOpen"
          ref="addReferenceDialogRef"
          :class="[
            'task-panel-dialog__overlay',
            'task-panel__references-dialog',
            `task-panel__references-dialog--${addReferenceTab}`,
            {
              'task-panel__references-dialog--has-preview': addReferenceTab === 'code' && !!addCodePreviewSnippet,
            },
          ]"
          role="dialog"
          aria-modal="true"
          tabindex="-1"
          aria-label="Add reference"
          data-testid="references-add-dialog"
          @click.self="closeAddReferenceDialog"
        >
          <UiCard class="task-panel-dialog__card">
            <form class="task-panel-dialog__form" @submit.prevent="submitAddReference">
              <header class="task-panel-dialog__header">
                <h2>Add reference</h2>
                <UiButton
                  variant="ghost"
                  icon-only
                  type="button"
                  aria-label="Close dialog"
                  title="Close dialog"
                  :disabled="addReferenceSubmitting"
                  @click="closeAddReferenceDialog"
                >
                  <IconGlyph name="close" />
                </UiButton>
              </header>

              <div class="task-panel__tabs task-panel__tabs--dialog" role="tablist" aria-label="Reference type">
                <button
                  type="button"
                  class="task-panel__tab"
                  :class="{ 'task-panel__tab--active': addReferenceTab === 'link' }"
                  role="tab"
                  data-testid="references-add-tab-link"
                  :aria-selected="addReferenceTab === 'link'"
                  @click="selectAddReferenceTab('link')"
                >
                  Link
                </button>
                <button
                  type="button"
                  class="task-panel__tab"
                  :class="{ 'task-panel__tab--active': addReferenceTab === 'code' }"
                  role="tab"
                  data-testid="references-add-tab-code"
                  :aria-selected="addReferenceTab === 'code'"
                  @click="selectAddReferenceTab('code')"
                >
                  Code
                </button>
                <button
                  type="button"
                  class="task-panel__tab"
                  :class="{ 'task-panel__tab--active': addReferenceTab === 'file' }"
                  role="tab"
                  data-testid="references-add-tab-file"
                  :aria-selected="addReferenceTab === 'file'"
                  @click="selectAddReferenceTab('file')"
                >
                  File
                </button>
              </div>

              <template v-if="addReferenceTab === 'link'">
                <label class="task-panel-dialog__field" for="task-panel-add-link-input">
                  <span class="muted">URL</span>
                  <UiInput
                    id="task-panel-add-link-input"
                    ref="addLinkInputRef"
                    v-model="addLinkUrl"
                    placeholder="https://example.com"
                  />
                </label>
              </template>

              <template v-else-if="addReferenceTab === 'file'">
                <label class="task-panel-dialog__field" for="task-panel-add-file-input">
                  <span class="muted">Repository path</span>
                  <UiInput
                    id="task-panel-add-file-input"
                    ref="addFileInputRef"
                    v-model="addFilePath"
                    :list="fileDatalistId"
                    placeholder="docs/notes.md"
                    autocomplete="off"
                  />
                  <datalist :id="fileDatalistId">
                    <option v-for="item in addFileSuggestions" :key="item" :value="item" />
                  </datalist>
                </label>
              </template>

              <template v-else>
                <label class="task-panel-dialog__field" for="task-panel-add-code-file-input">
                  <span class="muted">File</span>
                  <UiInput
                    id="task-panel-add-code-file-input"
                    ref="addCodeFileInputRef"
                    v-model="addCodeFile"
                    :list="codeFileDatalistId"
                    placeholder="src/main.rs"
                    autocomplete="off"
                  />
                  <datalist :id="codeFileDatalistId">
                    <option v-for="item in addCodeFileSuggestions" :key="item" :value="item" />
                  </datalist>
                </label>

                <div class="task-panel-dialog__row">
                  <label class="task-panel-dialog__field" for="task-panel-add-code-start">
                    <span class="muted">Line</span>
                    <UiInput
                      id="task-panel-add-code-start"
                      v-model="addCodeStartLine"
                      type="number"
                      min="1"
                      placeholder="1"
                    />
                  </label>
                  <label class="task-panel-dialog__field" for="task-panel-add-code-end">
                    <span class="muted">End (optional)</span>
                    <UiInput
                      id="task-panel-add-code-end"
                      v-model="addCodeEndLine"
                      type="number"
                      min="1"
                      placeholder=""
                    />
                  </label>
                </div>

                <div class="task-panel-dialog__preview" v-if="addCodePreviewRequested">
                  <p v-if="addCodePreviewError" class="task-panel__reference-error">{{ addCodePreviewError }}</p>
                  <UiLoader v-else-if="addCodePreviewLoading" size="sm">Loading preview…</UiLoader>
                  <template v-else-if="addCodePreviewSnippet">
                    <div class="task-panel__reference-meta">
                      <strong>{{ addCodePreviewSnippet.path }}</strong>
                      <span>Lines {{ addCodePreviewSnippet.start_line }}–{{ addCodePreviewSnippet.end_line }}</span>
                    </div>
                    <div class="task-panel__reference-snippet" ref="addCodePreviewSnippetRef">
                      <div
                        v-for="line in addCodePreviewSnippet.lines"
                        :key="line.number"
                        class="task-panel__reference-line"
                        :data-line-number="line.number"
                        :class="{
                          'task-panel__reference-line--highlight':
                            line.number >= addCodePreviewSnippet.highlight_start &&
                            line.number <= addCodePreviewSnippet.highlight_end,
                        }"
                      >
                        <span class="task-panel__reference-line-number">{{ line.number }}</span>
                        <span class="task-panel__reference-line-text">{{ line.text }}</span>
                      </div>
                    </div>
                  </template>
                </div>
              </template>

              <footer class="task-panel-dialog__footer">
                <UiButton
                  variant="primary"
                  type="submit"
                  :disabled="addReferenceSubmitting || !addReferencePayloadReady"
                >
                  {{
                    addReferenceSubmitting
                      ? 'Adding…'
                      : addReferenceTab === 'code'
                        ? 'Add code'
                        : addReferenceTab === 'file'
                          ? 'Add file'
                          : 'Add link'
                  }}
                </UiButton>
                <UiButton
                  variant="ghost"
                  type="button"
                  :disabled="addReferenceSubmitting"
                  @click="closeAddReferenceDialog"
                >
                  Cancel
                </UiButton>
              </footer>
            </form>
          </UiCard>
        </div>
      </Teleport>
    </template>
    <p v-else class="task-panel__empty-hint">References appear after the task is created.</p>
  </div>
</template>

<script setup lang="ts">
import { errorMessage } from '../../utils/errors'
import { computed, nextTick, onUnmounted, ref, watch, type ComponentPublicInstance } from 'vue'
import { api } from '../../api/client'
import type { ConfigInspectResult, ReferenceSnippet, SyncAuthProfile, SyncRemoteConfig, TaskDTO } from '../../api/types'
import IconGlyph from '../IconGlyph.vue'
import ReloadButton from '../ReloadButton.vue'
import UiButton from '../UiButton.vue'
import UiCard from '../UiCard.vue'
import UiInput from '../UiInput.vue'
import UiLoader from '../UiLoader.vue'
import { useModalStack } from '../../composables/useModalStack'
import { useFileProject, useFileViewer } from '../../composables/useFileViewer'
import { parseFileLocation } from '../../utils/fileReferences'
import {
  attachmentDisplayName,
  attachmentHoverTitle as buildAttachmentHoverTitle,
  attachmentUrl as buildAttachmentUrl,
  linkHref,
} from '../../utils/taskAttachments'
import { showToast } from '../toast'

type ReferenceEntry = {
  code?: string | null
  link?: string | null
  file?: string | null
  attachment?: string | null
  jira?: string | null
  github?: string | null
}

const GITHUB_WEB_BASE = 'https://github.com'

type ReferenceIconName = 'file' | 'download' | 'github' | 'jira' | 'send' | 'list'

const props = defineProps<{
  mode: 'create' | 'edit'
  task: { id?: string | null; references?: ReferenceEntry[] | null }
  attachmentsDir?: string | null
  /** An archived or deleted task: its references can only be read. */
  readOnly?: boolean
  /** The settings of the ticket's project, for GitHub and Jira links; null until they load. */
  projectConfig: ConfigInspectResult | null
  hoveredReferenceCode: string | null
  hoveredReferenceStyle: Record<string, string>
  hoveredReferenceLoading: boolean
  hoveredReferenceError: string | null
  hoveredReferenceSnippet: ReferenceSnippet | null
  hoveredReferenceCanExpand: boolean
  hoveredReferenceCanExpandBefore: boolean
  hoveredReferenceCanExpandAfter: boolean
  onReferenceEnter: (code?: string | null, event?: Event) => void
  onReferenceLeave: (code?: string | null) => void
  onReferencePreviewEnter: (code?: string | null) => void
  onReferencePreviewLeave: (code?: string | null) => void
  expandReferenceSnippet: (code?: string | null, direction?: 'before' | 'after') => void
  isReferenceLineHighlighted: (code: string, lineNumber: number) => boolean
  setReferencePreviewElement: (el: HTMLElement | null) => void
  /**
   * DEV-995: call when a request on ticket `id` starts; the returned function
   * takes the response, into the panel only while it still shows that ticket.
   */
  referenceResponse: (id: string) => (task: TaskDTO) => void
}>()

defineEmits<{ (e: 'reload'): void }>()

const taskId = computed(() => (props.task?.id || '').trim())

const { fileHref, openFile } = useFileViewer()
const fileProject = useFileProject()

// The file is in the ticket's repository (DEV-1019); the add dialog's suggestions
// and preview read that repository too (DEV-1148).
function referenceLocation(reference: string) {
  return { ...parseFileLocation(reference), project: fileProject?.value }
}

/** Names the reference as its row shows it: a ticket can have several of a kind. */
function removeLabel(reference: ReferenceEntry) {
  if (reference.link) return `Remove link ${reference.link}`
  if (reference.attachment) return `Remove attachment ${attachmentDisplayName(reference.attachment)}`
  if (reference.file) return `Remove repository file ${reference.file}`
  if (reference.github) return `Remove GitHub reference ${reference.github}`
  if (reference.jira) return `Remove Jira reference ${reference.jira}`
  if (reference.code) return `Remove code reference ${reference.code}`
  return 'Remove reference'
}

function openReferenceFile(event: MouseEvent, reference: string) {
  // Let the browser handle new-tab and new-window clicks.
  if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
  event.preventDefault()
  void openFile(referenceLocation(reference))
}

const references = computed(() =>
  (props.task?.references || []).filter((reference) =>
    Boolean(
      reference &&
      (reference.code ||
        reference.link ||
        reference.attachment ||
        reference.file ||
        reference.github ||
        reference.jira),
    ),
  ),
)

const addReferenceDialogOpen = ref(false)
const addReferenceTab = ref<'link' | 'code' | 'file'>('link')

const addLinkUrl = ref('')
const addLinkSubmitting = ref(false)
/** The refs hold UiInput instances; focus them when they expose focus(). */
function focusIfPossible(target: unknown) {
  ;(target as { focus?: () => void } | null)?.focus?.()
}

const addLinkInputRef = ref<HTMLElement | null>(null)

const addCodeFile = ref('')
const addCodeStartLine = ref('')
const addCodeEndLine = ref('')
const addCodeSubmitting = ref(false)
const addCodeFileInputRef = ref<HTMLElement | null>(null)
const addCodeFileSuggestions = ref<string[]>([])

const addFilePath = ref('')
const addFileSubmitting = ref(false)
const addFileInputRef = ref<HTMLElement | null>(null)
const addFileSuggestions = ref<string[]>([])
const addCodePreviewLoading = ref(false)
const addCodePreviewError = ref<string | null>(null)
const addCodePreviewSnippet = ref<ReferenceSnippet | null>(null)
const addCodePreviewSnippetRef = ref<HTMLElement | null>(null)
const addCodePreviewScrollFocus = ref<'start' | 'end' | null>(null)

const removingReferenceKey = ref<string | null>(null)

const addReferenceSubmitting = computed(
  () => addLinkSubmitting.value || addCodeSubmitting.value || addFileSubmitting.value,
)

const codeFileDatalistId = 'task-panel-code-file-suggestions'
const fileDatalistId = 'task-panel-file-suggestions'
let suggestFilesTimer: number | null = null
let previewTimer: number | null = null

function resetAddReferenceForm() {
  addLinkUrl.value = ''
  addCodeFile.value = ''
  addCodeStartLine.value = ''
  addCodeEndLine.value = ''
  addCodeFileSuggestions.value = []
  addFilePath.value = ''
  addFileSuggestions.value = []
  addCodePreviewSnippet.value = null
  addCodePreviewError.value = null
  addCodePreviewLoading.value = false
  addCodePreviewScrollFocus.value = null
}

function openAddReferenceDialog() {
  if (!taskId.value) return
  resetAddReferenceForm()
  addReferenceTab.value = 'link'
  addReferenceDialogOpen.value = true
  nextTick(() => {
    // UiInput renders an input internally; focus if possible.
    focusIfPossible(addLinkInputRef.value)
  })
}

function closeAddReferenceDialog() {
  if (addReferenceSubmitting.value) return
  addReferenceDialogOpen.value = false
}

watch(
  () => props.readOnly,
  (readOnly) => {
    if (readOnly) addReferenceDialogOpen.value = false
  },
)

const addReferenceDialogRef = ref<HTMLElement | null>(null)
useModalStack({
  open: () => addReferenceDialogOpen.value,
  overlay: addReferenceDialogRef,
  dialog: addReferenceDialogRef,
  onClose: closeAddReferenceDialog,
})

function selectAddReferenceTab(tab: 'link' | 'code' | 'file') {
  addReferenceTab.value = tab
  nextTick(() => {
    if (tab === 'link') {
      focusIfPossible(addLinkInputRef.value)
    } else if (tab === 'file') {
      focusIfPossible(addFileInputRef.value)
    } else {
      focusIfPossible(addCodeFileInputRef.value)
    }
  })
}

const addCodePayload = computed(() => {
  const file = addCodeFile.value.trim()
  if (!file) return null
  const start = Number(addCodeStartLine.value)
  if (!Number.isFinite(start) || start <= 0) return null

  const rawEnd = addCodeEndLine.value.trim()
  if (!rawEnd) {
    return { file, code: `${file}#${Math.floor(start)}` }
  }

  const end = Number(rawEnd)
  if (!Number.isFinite(end) || end <= 0) return null
  const startLine = Math.floor(start)
  const endLine = Math.floor(end)
  if (endLine < startLine) return null
  if (endLine === startLine) {
    return { file, code: `${file}#${startLine}` }
  }
  return { file, code: `${file}#${startLine}-${endLine}` }
})

const addCodePreviewRequested = computed(
  () => addReferenceDialogOpen.value && addReferenceTab.value === 'code' && !!addCodePayload.value,
)

const addReferencePayloadReady = computed(() => {
  if (addReferenceTab.value === 'link') {
    return addLinkUrl.value.trim().length > 0
  }
  if (addReferenceTab.value === 'file') {
    return addFilePath.value.trim().length > 0
  }
  return !!addCodePayload.value
})

async function submitAddReference() {
  if (addReferenceTab.value === 'link') {
    await submitAddLink()
    return
  }
  if (addReferenceTab.value === 'file') {
    await submitAddFile()
    return
  }
  await submitAddCode()
}

async function submitAddFile() {
  const id = taskId.value
  if (!id) return
  const respond = props.referenceResponse(id)
  const path = addFilePath.value.trim()
  if (!path) return

  addFileSubmitting.value = true
  try {
    const response = await api.addTaskFileReference({ id, path })
    respond(response.task)
    showToast(response.added ? 'Repository file reference added' : 'Repository file reference already attached')
    addReferenceDialogOpen.value = false
  } catch (error: unknown) {
    console.warn('Failed to add repository file reference', error)
    showToast(errorMessage(error) || 'Failed to add repository file reference')
  } finally {
    addFileSubmitting.value = false
  }
}

function scrollAddCodePreviewToFocusedLine(focus: 'start' | 'end') {
  const snippetContainer = addCodePreviewSnippetRef.value
  const snippet = addCodePreviewSnippet.value
  if (!snippetContainer || !snippet) return

  const endRequested = addCodeEndLine.value.trim().length > 0
  const lineNumber =
    focus === 'end' && endRequested ? snippet.highlight_end || snippet.highlight_start : snippet.highlight_start
  if (!lineNumber) return

  const target = snippetContainer.querySelector(`[data-line-number="${lineNumber}"]`) as HTMLElement | null
  if (!target) return

  const card = snippetContainer.closest('.task-panel-dialog__card') as HTMLElement | null
  const scrollContainer = snippetContainer.scrollHeight > snippetContainer.clientHeight + 2 ? snippetContainer : card
  if (!scrollContainer) return

  const containerRect = scrollContainer.getBoundingClientRect()
  const targetRect = target.getBoundingClientRect()
  const targetTop = targetRect.top - containerRect.top + scrollContainer.scrollTop
  const padding = 12

  scrollContainer.scrollTo({
    top: Math.max(0, targetTop - padding),
    behavior: 'auto',
  })
}

async function submitAddCode() {
  const id = taskId.value
  if (!id) return
  const respond = props.referenceResponse(id)
  const payload = addCodePayload.value
  if (!payload) return

  addCodeSubmitting.value = true
  try {
    const response = await api.addTaskCodeReference({ id, code: payload.code })
    respond(response.task)
    showToast(response.added ? 'Code reference added' : 'Code reference already attached')
    addReferenceDialogOpen.value = false
  } catch (error: unknown) {
    console.warn('Failed to add code reference', error)
    showToast(errorMessage(error) || 'Failed to add code reference')
  } finally {
    addCodeSubmitting.value = false
  }
}

async function refreshFileSuggestions(query: string, target: 'code' | 'file') {
  const cleaned = query.trim()
  if (!cleaned) {
    if (target === 'code') addCodeFileSuggestions.value = []
    else addFileSuggestions.value = []
    return
  }
  try {
    const suggestions = await api.suggestReferenceFiles(cleaned, 30, fileProject?.value)
    if (target === 'code') addCodeFileSuggestions.value = suggestions
    else addFileSuggestions.value = suggestions
  } catch {
    if (target === 'code') addCodeFileSuggestions.value = []
    else addFileSuggestions.value = []
  }
}

function watchFileSuggestions(source: typeof addCodeFile, target: 'code' | 'file') {
  watch(source, (value) => {
    if (!(addReferenceDialogOpen.value && addReferenceTab.value === target)) return
    if (suggestFilesTimer !== null && typeof window !== 'undefined') {
      window.clearTimeout(suggestFilesTimer)
    }
    if (typeof window === 'undefined') return
    suggestFilesTimer = window.setTimeout(() => {
      refreshFileSuggestions(value, target)
    }, 120)
  })
}

watchFileSuggestions(addCodeFile, 'code')
watchFileSuggestions(addFilePath, 'file')

function schedulePreviewFetch() {
  if (previewTimer !== null && typeof window !== 'undefined') {
    window.clearTimeout(previewTimer)
  }
  if (typeof window === 'undefined') return
  previewTimer = window.setTimeout(() => {
    fetchAddCodePreview()
  }, 140)
}

watch([addCodeFile, addCodeStartLine, addCodeEndLine, addReferenceDialogOpen, addReferenceTab], () => {
  if (!(addReferenceDialogOpen.value && addReferenceTab.value === 'code')) return
  schedulePreviewFetch()
})

watch(addCodeStartLine, () => {
  if (!(addReferenceDialogOpen.value && addReferenceTab.value === 'code')) return
  addCodePreviewScrollFocus.value = 'start'
})

watch(addCodeEndLine, () => {
  if (!(addReferenceDialogOpen.value && addReferenceTab.value === 'code')) return
  addCodePreviewScrollFocus.value = 'end'
})

async function fetchAddCodePreview() {
  const payload = addCodePayload.value
  if (!payload) {
    addCodePreviewSnippet.value = null
    addCodePreviewError.value = null
    addCodePreviewLoading.value = false
    return
  }
  addCodePreviewLoading.value = true
  addCodePreviewError.value = null
  try {
    addCodePreviewSnippet.value = await api.referenceSnippet(payload.code, { before: 6, after: 6 }, fileProject?.value)
    const focus = addCodePreviewScrollFocus.value
    if (focus) {
      addCodePreviewScrollFocus.value = null
      await nextTick()
      if (typeof window !== 'undefined') {
        await new Promise<void>((resolve) => window.requestAnimationFrame(() => resolve()))
      }
      scrollAddCodePreviewToFocusedLine(focus)
    }
  } catch (error: unknown) {
    addCodePreviewSnippet.value = null
    addCodePreviewError.value = errorMessage(error) || 'Failed to load preview'
  } finally {
    addCodePreviewLoading.value = false
  }
}

async function submitAddLink() {
  const id = taskId.value
  if (!id) return
  const respond = props.referenceResponse(id)

  const url = addLinkUrl.value.trim()
  if (!url) return
  if (!(url.startsWith('http://') || url.startsWith('https://'))) {
    showToast('Link must start with http:// or https://')
    return
  }

  addLinkSubmitting.value = true
  try {
    const response = await api.addTaskLinkReference({ id, url })
    respond(response.task)
    showToast(response.added ? 'Link added' : 'Link already attached')
    addReferenceDialogOpen.value = false
  } catch (error: unknown) {
    console.warn('Failed to add link reference', error)
    showToast(errorMessage(error) || 'Failed to add link')
  } finally {
    addLinkSubmitting.value = false
  }
}

function referenceStableKey(reference: ReferenceEntry): string {
  if (!reference) return ''
  const link = typeof reference.link === 'string' ? reference.link.trim() : ''
  if (link) return `link:${link}`
  const attachment = typeof reference.attachment === 'string' ? reference.attachment.trim() : ''
  if (attachment) return `attachment:${attachment}`
  const file = typeof reference.file === 'string' ? reference.file.trim() : ''
  if (file) return `file:${file}`
  const github = typeof reference.github === 'string' ? reference.github.trim() : ''
  if (github) return `github:${github}`
  const jira = typeof reference.jira === 'string' ? reference.jira.trim() : ''
  if (jira) return `jira:${jira}`
  const code = typeof reference.code === 'string' ? reference.code.trim() : ''
  if (code) return `code:${code}`
  return ''
}

function referenceIcon(reference: ReferenceEntry): ReferenceIconName {
  if (typeof reference.attachment === 'string' && reference.attachment.trim()) return 'download'
  if (typeof reference.file === 'string' && reference.file.trim()) return 'file'
  if (typeof reference.github === 'string' && reference.github.trim()) return 'github'
  if (typeof reference.jira === 'string' && reference.jira.trim()) return 'jira'
  if (typeof reference.link === 'string' && reference.link.trim()) return 'send'
  return 'list'
}

// Hover-preview key: code refs keep their anchored form, repository files
// preview anchorless through the same snippet endpoint. Managed attachments
// and external references have no repository preview.
function referencePreviewKey(reference: ReferenceEntry): string | null {
  if (!reference) return null
  const code = typeof reference.code === 'string' ? reference.code.trim() : ''
  if (code) return code
  const file = typeof reference.file === 'string' ? reference.file.trim() : ''
  if (file) return file
  return null
}

function referenceLink(reference: ReferenceEntry): string | undefined {
  const jira = typeof reference.jira === 'string' ? reference.jira.trim() : ''
  if (jira) {
    return buildJiraReferenceLink(jira)
  }
  const github = typeof reference.github === 'string' ? reference.github.trim() : ''
  if (github) {
    return buildGithubReferenceLink(github)
  }
  return undefined
}

function buildJiraReferenceLink(reference: string): string | undefined {
  const remotes = currentRemotes()
  const profiles = currentAuthProfiles()
  const parsed = parseJiraReference(reference)
  if (!parsed) return undefined

  const remote = findJiraRemote(remotes, parsed.project)
  const profile = findJiraAuthProfile(profiles, remote)
  const baseUrl = jiraBaseUrlFromProfile(profile)
  if (!baseUrl) return undefined

  return `${stripTrailingSlash(baseUrl)}/browse/${encodeURIComponent(parsed.key)}`
}

function buildGithubReferenceLink(reference: string): string | undefined {
  if (!props.projectConfig) return undefined
  const remotes = currentRemotes()
  const parsed = parseGithubReference(reference)
  if (!parsed) return undefined

  const repo = parsed.repo || findGithubRemote(remotes)?.repo
  if (!repo) return undefined

  const normalizedRepo = normalizeRepo(repo)
  const webBase = githubWebBase(remotes, normalizedRepo)
  return webBase ? `${webBase}/${normalizedRepo}/issues/${parsed.number}` : undefined
}

/**
 * The web address of the GitHub server with `repo`: that of the remotes that sync it, else of all
 * GitHub remotes. Null when it is unknown or the remotes are on different servers.
 */
function githubWebBase(remotes: Record<string, SyncRemoteConfig>, repo: string): string | null {
  const candidates = Object.values(remotes).filter((remote) => remote?.provider === 'github')
  const matching = candidates.filter((remote) => normalizeRepo(remote.repo || '') === repo)
  const bases = new Set((matching.length ? matching : candidates).map(githubRemoteWebBase))
  if (!bases.size) return GITHUB_WEB_BASE
  const [base] = bases
  return bases.size === 1 && base ? base : null
}

/** Like the sync, only the profile the remote names counts. */
function githubRemoteWebBase(remote: SyncRemoteConfig): string | null {
  const profile = currentAuthProfiles()[(remote.auth_profile || '').trim()]
  if (profile?.provider && profile.provider !== 'github') return null
  const api = profile?.api_url
  return api === undefined || api === null ? GITHUB_WEB_BASE : githubWebBaseFromApi(api)
}

/**
 * GitHub's API addresses: `https://api.github.com`, `https://api.<name>.ghe.com` (Enterprise Cloud
 * with its own domain) and `https://<host>/api/v3` (Enterprise Server). Null for any other.
 */
function githubWebBaseFromApi(apiUrl: string): string | null {
  if (!URL.canParse(apiUrl)) return null
  const url = new URL(apiUrl)
  if (url.protocol !== 'https:' && url.protocol !== 'http:') return null
  if (url.hostname === 'api.github.com') return GITHUB_WEB_BASE
  const cloud = /^api\.([^.]+\.ghe\.com)$/.exec(url.hostname)
  if (cloud) return `https://${cloud[1]}`
  return stripTrailingSlash(url.pathname) === '/api/v3' ? url.origin : null
}

function currentRemotes(): Record<string, SyncRemoteConfig> {
  return props.projectConfig?.effective?.remotes ?? {}
}

function currentAuthProfiles(): Record<string, SyncAuthProfile> {
  return props.projectConfig?.auth_profiles ?? {}
}

/** The only GitHub remote, whose repository a reference without one (`#7`) means. */
function findGithubRemote(remotes: Record<string, SyncRemoteConfig>): SyncRemoteConfig | null {
  const candidates = Object.values(remotes).filter((remote) => remote?.provider === 'github')
  return candidates.length === 1 ? (candidates[0] ?? null) : null
}

function findJiraRemote(remotes: Record<string, SyncRemoteConfig>, project: string | null): SyncRemoteConfig | null {
  const candidates = Object.values(remotes).filter((remote) => remote?.provider === 'jira')
  if (project) {
    const normalized = project.trim().toUpperCase()
    const match = candidates.find((remote) => (remote.project || '').trim().toUpperCase() === normalized)
    if (match) return match
  }
  if (candidates.length === 1) return candidates[0] ?? null
  return null
}

function findJiraAuthProfile(
  profiles: Record<string, SyncAuthProfile>,
  remote: SyncRemoteConfig | null,
): SyncAuthProfile | null {
  if (remote?.auth_profile) {
    return profiles[remote.auth_profile] ?? null
  }
  const entries = Object.values(profiles)
  if (entries.length === 1) return entries[0] ?? null
  const jiraProfiles = entries.filter((profile) => !profile.provider || profile.provider === 'jira')
  if (jiraProfiles.length === 1) return jiraProfiles[0] ?? null
  return null
}

function normalizeRepo(value: string): string {
  return value.trim().replace(/^\/+/, '').replace(/\/+$/, '').toLowerCase()
}

function parseGithubReference(value: string): { repo: string | null; number: string } | null {
  const cleaned = trimPlatformPrefix(value, 'github')
  const [repoPart, numPart] = cleaned.split('#')
  if (!numPart) return null
  const number = numPart.trim()
  if (!number) return null
  const repo = repoPart?.trim() ? repoPart.trim() : null
  return { repo, number }
}

function parseJiraReference(value: string): { key: string; project: string | null } | null {
  const cleaned = trimPlatformPrefix(value, 'jira')
  const trimmed = cleaned.trim()
  if (!trimmed) return null
  if (!trimmed.includes('-')) {
    return { key: trimmed, project: null }
  }
  const [projectPart, ...rest] = trimmed.split('-')
  const project = (projectPart ?? '').trim().toUpperCase()
  const suffix = rest.join('-').trim()
  if (!project || !suffix) {
    return { key: trimmed, project: project || null }
  }
  return { key: `${project}-${suffix}`, project }
}

function jiraBaseUrlFromProfile(profile: SyncAuthProfile | null): string | null {
  if (!profile) return null
  const base = (profile.base_url || '').trim()
  if (base) return stripTrailingSlash(base)
  const api = (profile.api_url || '').trim()
  if (!api) return null
  const trimmed = stripTrailingSlash(api)
  const lower = trimmed.toLowerCase()
  const restIndex = lower.indexOf('/rest/api')
  if (restIndex >= 0) {
    return trimmed.slice(0, restIndex)
  }
  return trimmed
}

function stripTrailingSlash(value: string): string {
  return value.replace(/\/+$/, '')
}

function trimPlatformPrefix(value: string, prefix: string): string {
  const trimmed = value.trim()
  const lower = trimmed.toLowerCase()
  const needle = `${prefix.toLowerCase()}:`
  if (lower.startsWith(needle)) {
    return trimmed.slice(needle.length).trim()
  }
  return trimmed
}

async function removeReference(reference: ReferenceEntry) {
  const id = taskId.value
  if (!id) return
  const respond = props.referenceResponse(id)

  const key = referenceStableKey(reference)
  if (!key) return
  if (removingReferenceKey.value) return

  // If we're removing the currently-hovered previewed ref, dismiss the preview immediately.
  const previewKey = referencePreviewKey(reference)
  if (previewKey && props.hoveredReferenceCode === previewKey) {
    props.onReferenceLeave(previewKey)
    props.onReferencePreviewLeave(previewKey)
  }

  removingReferenceKey.value = key
  try {
    const link = typeof reference.link === 'string' ? reference.link.trim() : ''
    const attachment = typeof reference.attachment === 'string' ? reference.attachment.trim() : ''
    const file = typeof reference.file === 'string' ? reference.file.trim() : ''
    const code = typeof reference.code === 'string' ? reference.code.trim() : ''
    const github = typeof reference.github === 'string' ? reference.github.trim() : ''
    const jira = typeof reference.jira === 'string' ? reference.jira.trim() : ''

    if (link) {
      const response = await api.removeTaskLinkReference({ id, url: link })
      respond(response.task)
      showToast(response.removed ? 'Link removed' : 'Link already removed')
      return
    }

    if (attachment) {
      const response = await api.removeTaskAttachment({ id, stored_path: attachment })
      respond(response.task)
      const name = attachmentDisplayName(attachment)
      if (response.deleted) {
        showToast(`Removed ${name}`)
      } else if (response.still_referenced) {
        showToast(`Removed ${name} (file kept: still in use)`)
      } else {
        showToast(`Removed ${name} (file may already be gone)`)
      }
      return
    }

    if (file) {
      const response = await api.removeTaskFileReference({ id, path: file })
      respond(response.task)
      showToast(response.removed ? 'Repository file reference removed' : 'Repository file reference already removed')
      return
    }

    if (code) {
      const response = await api.removeTaskCodeReference({ id, code })
      respond(response.task)
      showToast(response.removed ? 'Code reference removed' : 'Code reference already removed')
      return
    }

    if (github) {
      const response = await api.removeTaskReference({ id, kind: 'github', value: github })
      respond(response.task)
      showToast(response.removed ? 'GitHub reference removed' : 'GitHub reference already removed')
      return
    }

    if (jira) {
      const response = await api.removeTaskReference({ id, kind: 'jira', value: jira })
      respond(response.task)
      showToast(response.removed ? 'Jira reference removed' : 'Jira reference already removed')
      return
    }
  } catch (error: unknown) {
    console.warn('Failed to remove reference', { reference, error })
    showToast(errorMessage(error) || 'Failed to remove reference')
  } finally {
    removingReferenceKey.value = null
  }
}

const attachmentUrl = (relPath: string) => buildAttachmentUrl(relPath, props.task?.id)
const attachmentHoverTitle = (relPath: string) => buildAttachmentHoverTitle(relPath, props.attachmentsDir)

const previewTitle = computed(() => {
  if (props.hoveredReferenceSnippet?.path) {
    return props.hoveredReferenceSnippet.path
  }
  if (props.hoveredReferenceCode) {
    return props.hoveredReferenceCode
  }
  return 'Reference'
})

const rootRef = ref<HTMLElement | null>(null)
const previewTarget = computed<HTMLElement | string>(() => rootRef.value?.closest<HTMLElement>('.task-panel') ?? 'body')
const previewElement = ref<HTMLElement | null>(null)

watch(previewElement, (element) => {
  props.setReferencePreviewElement(element)
})

onUnmounted(() => {
  props.setReferencePreviewElement(null)
  if (typeof window !== 'undefined') {
    if (suggestFilesTimer !== null) window.clearTimeout(suggestFilesTimer)
    if (previewTimer !== null) window.clearTimeout(previewTimer)
  }
  suggestFilesTimer = null
  previewTimer = null
})

function handleReferenceEnter(code: string | null | undefined, event?: Event) {
  props.onReferenceEnter(code ?? null, event)
}

function handleReferenceLeave(code: string | null | undefined) {
  props.onReferenceLeave(code ?? null)
}

function handleReferencePreviewEnter(code: string | null | undefined) {
  props.onReferencePreviewEnter(code ?? null)
}

function handleReferencePreviewLeave(code: string | null | undefined) {
  props.onReferencePreviewLeave(code ?? null)
}

function expandReference(direction: 'before' | 'after') {
  if (!props.hoveredReferenceCode) return
  props.expandReferenceSnippet(props.hoveredReferenceCode, direction)
}

function setPreviewElement(refValue: Element | ComponentPublicInstance | null) {
  if (!refValue) {
    previewElement.value = null
    return
  }
  if (refValue instanceof HTMLElement) {
    previewElement.value = refValue
    return
  }
  const element = (refValue as ComponentPublicInstance).$el as HTMLElement | null
  previewElement.value = element || null
}
</script>

<style scoped>
.task-panel__references-dialog {
  padding: var(--space-3, 0.75rem);
}

.task-panel__references-dialog .task-panel-dialog__card {
  transition:
    width var(--duration-med) var(--ease-standard),
    max-height var(--duration-med) var(--ease-standard);
  will-change: width, max-height;
}

.task-panel__references-dialog--link .task-panel-dialog__card {
  width: min(520px, 100%);
}

.task-panel__references-dialog--code .task-panel-dialog__card {
  width: min(520px, 100%);
  max-height: clamp(300px, 60vh, 520px);
}

.task-panel__references-dialog--code.task-panel__references-dialog--has-preview .task-panel-dialog__card {
  width: min(980px, 100%);
  max-height: clamp(360px, 92vh, 1200px);
}

.task-panel__references-dialog--code.task-panel__references-dialog--has-preview .task-panel__reference-snippet {
  max-height: none;
}

.task-panel__references h4 {
  margin: 0 0 var(--space-2, 0.5rem);
  font-size: var(--text-sm, 0.875rem);
  color: var(--color-muted, var(--muted));
  font-weight: 600;
}

.task-panel__references-list {
  list-style: none;
  padding: 0;
  margin: 0;
  display: flex;
  flex-direction: column;
  gap: var(--space-2, 0.5rem);
}

.task-panel__reference-item {
  display: flex;
  align-items: flex-start;
  gap: var(--space-2, 0.5rem);
  position: relative;
  overflow: visible;
  min-width: 0;
}

.task-panel__reference-item--interactive {
  cursor: pointer;
}

.task-panel__reference-item--interactive:focus {
  outline: 2px solid color-mix(in oklab, var(--color-primary) 60%, transparent);
  outline-offset: 2px;
}

.task-panel__reference-kind {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
  width: 1em;
  height: 1em;
  margin-top: 0.1rem;
  color: var(--color-muted, var(--muted));
}

.task-panel__reference-text {
  font-size: var(--text-sm, 0.875rem);
  word-break: break-word;
  min-width: 0;
}

.task-panel__reference-link {
  font-size: var(--text-sm, 0.875rem);
  color: var(--color-primary);
  text-decoration: none;
  word-break: break-word;
  min-width: 0;
}

.task-panel__reference-link:hover {
  text-decoration: underline;
}

.task-panel__reference-remove {
  margin-left: auto;
  flex: 0 0 auto;
}

.task-panel__reference-preview {
  position: fixed;
  top: 0;
  left: 0;
  z-index: 90;
  width: max-content;
  max-width: min(980px, calc(100vw - 2rem));
  max-height: calc(100vh - 2rem);
  overflow: auto;
  scrollbar-gutter: stable;
  padding: var(--space-4, 1rem);
  border-radius: var(--radius-lg, 0.75rem);
  border: 1px solid var(--color-border, var(--border));
  background: var(--color-surface, var(--bg));
  box-shadow: var(--shadow-dialog);
  display: flex;
  flex-direction: column;
  gap: var(--space-2, 0.5rem);
}

.task-panel__reference-preview .task-panel__reference-snippet {
  max-height: none;
  overflow: visible;
}

.task-panel__reference-meta {
  font-size: var(--text-xs, 0.75rem);
  color: var(--color-muted, var(--muted));
  display: flex;
  gap: var(--space-1, 0.25rem);
  align-items: baseline;
}

.task-panel__reference-snippet {
  max-height: 420px;
  overflow: auto;
  border-radius: var(--radius-md, 0.375rem);
  background: color-mix(in oklab, var(--color-surface, var(--bg)) 88%, transparent);
  border: 1px solid color-mix(in oklab, var(--color-border, var(--border)) 60%, transparent);
  font-family: var(--font-mono);
}

.task-panel__reference-actions {
  display: flex;
  justify-content: flex-end;
  gap: var(--space-2, 0.5rem);
  flex-wrap: wrap;
  margin-top: var(--space-2, 0.5rem);
}

.task-panel__reference-line {
  display: grid;
  grid-template-columns: minmax(2.5rem, auto) 1fr;
  gap: var(--space-2, 0.5rem);
  padding: 0 var(--space-3, 0.75rem);
  white-space: pre;
  font-size: var(--text-xs, 0.75rem);
}

.task-panel__reference-line-number {
  color: var(--color-muted, var(--muted));
  text-align: right;
  user-select: none;
}

.task-panel__reference-line-text {
  color: var(--color-fg, var(--fg));
}

.task-panel__reference-line--highlight {
  background: color-mix(in oklab, var(--color-primary) 18%, transparent);
}

.task-panel__reference-error {
  margin: 0;
  font-size: var(--text-xs, 0.75rem);
  color: var(--color-danger-strong);
}
</style>
