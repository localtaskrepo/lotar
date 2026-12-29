<template>
  <section class="config-page">
    <PageHeader
      reload-label="Reload configuration"
      :reloading="loading"
      :reload-disabled="loading || saving"
      @reload="handleReload"
    >
      <template #title>Configuration</template>
      <template #subtitle>
        Compare global defaults with per-project overrides, edit safely, and see where each value comes from.
      </template>
      <template #view>
        <UiButton icon-only type="button" aria-label="Open help" title="Open help" @click="helpOpen = true">
          <IconGlyph name="help" />
        </UiButton>
      </template>
      <template #toolbar>
        <ConfigSearch
          v-if="inspectData"
          :root="configMainRef"
          :sections="visibleSections.map((entry) => entry.id)"
          :open-section="openSearchSection"
        />
        <UiSelect
          :key="scopeSelectKey"
          :model-value="project"
          class="scope-select toolbar-select"
          aria-label="Project scope"
          :disabled="saving"
          @update:model-value="requestScope"
        >
          <option value="">Global defaults</option>
          <option v-for="p in projects" :key="p.prefix" :value="p.prefix">{{ formatProjectLabel(p) }}</option>
        </UiSelect>
        <UiButton type="button" class="new-project-button" :disabled="loading || saving" @click="openCreateDialog">
          <IconGlyph name="plus" aria-hidden="true" />
          <span>New project</span>
        </UiButton>
      </template>
    </PageHeader>

    <HubScopeNote v-if="!project" subject="settings" />

    <div v-if="error" class="alert alert-error">{{ error }}</div>
    <div v-else-if="loading" class="alert alert-info">Loading configuration…</div>

    <SettingsChangedNotice
      v-if="!loading && settingsConflict"
      :rules-unsaved="settingsConflict.rulesUnsaved"
      @reload="reloadSettings"
    />
    <RulesChangedNotice
      v-if="!loading && rulesConflict"
      :settings-saved="rulesConflict.settingsSaved"
      @reload="reloadRules"
    />

    <div v-if="!loading && saveWarnings.length" class="alert alert-warning">
      <p class="alert-title">Configuration saved with warnings:</p>
      <ul>
        <li v-for="(warning, idx) in saveWarnings" :key="`warn-${idx}`">{{ warning }}</li>
      </ul>
    </div>
    <div v-if="!loading && saveInfoMessages.length" class="alert alert-info subtle">
      <p class="alert-title">Additional notes:</p>
      <ul>
        <li v-for="(info, idx) in saveInfoMessages" :key="`info-${idx}`">{{ info }}</li>
      </ul>
    </div>

    <div v-if="inspectData" class="config-body">
      <nav class="config-nav" aria-label="Configuration sections">
        <ul class="config-nav__list">
          <li v-for="entry in visibleSections" :key="entry.id">
            <a
              :href="sectionHref(entry.id)"
              :class="['config-nav__link', { 'config-nav__link--active': entry.id === activeSection }]"
              :aria-current="entry.id === activeSection ? 'page' : undefined"
              :data-section-link="entry.id"
              :title="entry.summary"
              @click.prevent="selectSection(entry.id)"
            >
              <span class="config-nav__label">{{ entry.label }}</span>
              <span
                v-if="sectionErrorIds.has(entry.id)"
                class="config-nav__badge config-nav__badge--error"
                title="Has errors"
              >
                !<span class="config-nav__sr">(has errors)</span>
              </span>
              <span
                v-else-if="sectionDirtyIds.has(entry.id)"
                class="config-nav__badge config-nav__badge--dirty"
                title="Unsaved changes"
              >
                <span class="config-nav__sr">(unsaved changes)</span>
              </span>
            </a>
          </li>
        </ul>
      </nav>

      <!-- Loading fills the form again, also after a save: an edit made meanwhile would be lost (DEV-2305). -->
      <div ref="configMainRef" class="config-main" :inert="loading || saving || undefined">
        <section
          v-show="activeSection === 'general'"
          :id="`config-section-general`"
          class="config-section"
          data-section="general"
          :aria-label="sectionLabel('general')"
        >
          <h2 class="config-nav__sr">{{ sectionLabel('general') }}</h2>
          <div v-if="isGlobal" class="config-section__item">
            <ConfigServerSection
              v-model="form.serverPort"
              v-model:web-ui-path="form.webUiPath"
              :error="errors.server_port"
              :group-source="serverPortSource"
              :field-source-label="serverPortSourceLabel"
              :field-source-class="serverPortSourceClass"
              @validate="validateField('server_port')"
            />
          </div>
          <div v-if="!isGlobal" class="config-section__item">
            <ConfigGroup title="Project" :description="projectOverviewDescription">
              <div class="field-grid">
                <div class="field">
                  <label class="field-label" for="config-project-name">Project name</label>
                  <UiInput
                    id="config-project-name"
                    v-model="form.projectName"
                    maxlength="100"
                    @blur="validateField('project_name')"
                    :placeholder="currentProject?.name || 'Project display name'"
                  />
                  <p v-if="errors.project_name" class="field-error">{{ errors.project_name }}</p>
                </div>
              </div>
            </ConfigGroup>
          </div>
        </section>

        <section
          v-show="activeSection === 'defaults'"
          :id="`config-section-defaults`"
          class="config-section"
          data-section="defaults"
          :aria-label="sectionLabel('defaults')"
        >
          <h2 class="config-nav__sr">{{ sectionLabel('defaults') }}</h2>
          <div class="config-section__item">
            <ConfigDefaultsSection
              :description="
                isGlobal
                  ? 'Applied when a task is created without these values.'
                  : 'Override defaults for new tasks in this project; inherit keeps the global value.'
              "
              :is-global="isGlobal"
              :errors="errors"
              v-model:default-project="form.defaultProject"
              v-model:default-status="form.defaultStatus"
              v-model:default-priority="form.defaultPriority"
              v-model:default-reporter="form.defaultReporter"
              v-model:default-assignee="form.defaultAssignee"
              v-model:default-tags="form.defaultTags"
              :status-options="statusOptions"
              :priority-options="priorityOptions"
              :tag-suggestions="tagSuggestions"
              :global-status="inspectData.global_effective?.default_status"
              :global-priority="inspectData.global_effective?.default_priority"
              :global-reporter="inspectData.global_effective?.default_reporter"
              :global-assignee="inspectData.global_effective?.default_assignee"
              :inherited-tags="inheritedTags"
              @inherit="inheritList"
              :source-for="sourceFor"
              :provenance-label="provenanceLabel"
              :provenance-class="provenanceClass"
              @validate="validateField"
            />
          </div>
        </section>

        <section
          v-show="activeSection === 'workflow'"
          :id="`config-section-workflow`"
          class="config-section"
          data-section="workflow"
          :aria-label="sectionLabel('workflow')"
        >
          <h2 class="config-nav__sr">{{ sectionLabel('workflow') }}</h2>
          <div class="config-section__item">
            <ConfigWorkflowSection
              :description="workflowDescription"
              v-model:issue-states="form.issueStates"
              v-model:issue-types="form.issueTypes"
              v-model:issue-priorities="form.issuePriorities"
              v-model:issue-done-states="form.issueDoneStates"
              :status-suggestions="statusSuggestions"
              :type-suggestions="typeSuggestions"
              :priority-suggestions="prioritySuggestions"
              :issue-states-error="errors.issue_states"
              :issue-types-error="errors.issue_types"
              :issue-priorities-error="errors.issue_priorities"
              :issue-done-states-error="errors.issue_done_states"
              :issue-states-source="sourceFor('issue_states')"
              :issue-types-source="sourceFor('issue_types')"
              :issue-priorities-source="sourceFor('issue_priorities')"
              :issue-done-states-source="sourceFor('issue_done_states')"
              :automatic-label="doneStatesAutomaticLabel"
              :effective-summary="doneStatesEffectiveSummary"
              :effective-done-labels="effectiveDoneLabels"
              :provenance-label="provenanceLabel"
              :provenance-class="provenanceClass"
              @validate="validateField"
            />
          </div>
        </section>

        <section
          v-show="activeSection === 'fields'"
          :id="`config-section-fields`"
          class="config-section"
          data-section="fields"
          :aria-label="sectionLabel('fields')"
        >
          <h2 class="config-nav__sr">{{ sectionLabel('fields') }}</h2>
          <div class="config-section__item">
            <ConfigTaxonomySection
              :description="taxonomyDescription"
              :is-global="isGlobal"
              v-model:tags-mode="form.tagsMode"
              v-model:tags="form.tags"
              v-model:custom-fields-mode="form.customFieldsMode"
              v-model:custom-fields="form.customFields"
              :global-tags="inspectData.global_effective?.tags ?? []"
              :global-custom-fields="inspectData.global_effective?.custom_fields ?? []"
              :tags-error="errors.tags"
              :custom-fields-error="errors.custom_fields"
              :tags-source="sourceFor('tags')"
              :custom-fields-source="sourceFor('custom_fields')"
              v-model:tag-colors="form.tagColors"
              :tag-suggestions="tagSuggestions"
              :global-tag-properties="isGlobal ? null : (inspectData.global_effective?.tag_properties ?? null)"
              :tag-colors-error="errors.tag_properties"
              :tag-colors-source="sourceFor('tag_properties')"
              v-model:version-fields="form.versionFields"
              :global-field-properties="
                isGlobal ? null : (inspectData.global_effective?.custom_field_properties ?? null)
              "
              :version-fields-error="errors.custom_field_properties"
              :version-fields-source="sourceFor('custom_field_properties')"
              v-model:ui-custom-fields-from="form.uiCustomFieldsFrom"
              :global-custom-fields-from="inspectData.global_effective?.ui_custom_fields_from"
              :custom-fields-from-source="sourceFor('ui_custom_fields_from')"
              :provenance-label="provenanceLabel"
              :provenance-class="provenanceClass"
              @validate="validateField"
              :project="isGlobal ? '' : project"
              @add-tag-color="(tag?: string, color?: string) => addTagColor(tag, color)"
              @remove-tag-color="removeTagColor"
            />
          </div>
        </section>

        <section
          v-show="activeSection === 'people'"
          :id="`config-section-people`"
          class="config-section"
          data-section="people"
          :aria-label="sectionLabel('people')"
        >
          <h2 class="config-nav__sr">{{ sectionLabel('people') }}</h2>
          <div class="config-section__item">
            <ConfigPeopleSection
              :description="peopleDescription"
              :is-global="isGlobal"
              v-model:members="form.members"
              v-model:strict-members="form.strictMembers"
              v-model:auto-populate-members="form.autoPopulateMembers"
              v-model:review-reviewers="form.reviewReviewers"
              :members-error="errors.members"
              :review-reviewers-error="errors.review_reviewers"
              :global-members="inspectData.global_effective?.members ?? []"
              :source-for="sourceFor"
              :toggle-select-options="toggleSelectOptions"
              :provenance-label="provenanceLabel"
              :provenance-class="provenanceClass"
              @validate="validateField"
            />
          </div>
        </section>

        <section
          v-show="activeSection === 'automation'"
          :id="`config-section-automation`"
          class="config-section"
          data-section="automation"
          :aria-label="sectionLabel('automation')"
        >
          <h2 class="config-nav__sr">{{ sectionLabel('automation') }}</h2>
          <div class="config-section__item">
            <ConfigAutomationSection
              :description="automationDescription"
              :group-source="sourceFor('auto_set_reporter')"
              :is-global="isGlobal"
              v-model:auto-set-reporter="form.autoSetReporter"
              v-model:auto-assign-on-status="form.autoAssignOnStatus"
              v-model:auto-codeowners-assign="form.autoCodeownersAssign"
              v-model:auto-tags-from-path="form.autoTagsFromPath"
              v-model:auto-branch-infer-type="form.autoBranchInferType"
              v-model:auto-branch-infer-status="form.autoBranchInferStatus"
              v-model:auto-branch-infer-priority="form.autoBranchInferPriority"
              v-model:auto-identity="form.autoIdentity"
              v-model:auto-identity-git="form.autoIdentityGit"
              v-model:auto-reciprocal-relationships="form.autoReciprocalRelationships"
              v-model:auto-link-mentions="form.autoLinkMentions"
              :toggle-select-options="toggleSelectOptions"
              :provenance-label="provenanceLabel"
              :provenance-class="provenanceClass"
              :source-for="sourceFor"
            />
          </div>
          <div
            class="config-section__item"
            data-testid="config-automation-rules"
            :inert="automationLoading || undefined"
          >
            <ConfigGroup title="Automation rules" :description="automationRulesDescription">
              <AutomationRulesEditor
                v-model="automationScopeYaml"
                :effective-yaml="automationEffectiveYaml"
                :loading="automationLoading"
                :error="automationError"
                :source-label="automationSourceLabel"
                :scope-hint="
                  isGlobal
                    ? 'Edit .tasks/automation.yml. Leave it empty to clear the scoped file.'
                    : `Edit .tasks/${project}/automation.yml. Leave it empty to inherit from higher scopes.`
                "
              />
            </ConfigGroup>
          </div>
        </section>

        <section
          v-show="activeSection === 'git'"
          :id="`config-section-git`"
          class="config-section"
          data-section="git"
          :aria-label="sectionLabel('git')"
        >
          <h2 class="config-nav__sr">{{ sectionLabel('git') }}</h2>
          <div class="config-section__item">
            <ConfigScanningSection
              :description="scanningDescription"
              :is-global="isGlobal"
              v-model:scan-signal-words="form.scanSignalWords"
              v-model:scan-ticket-patterns="form.scanTicketPatterns"
              v-model:scan-enable-ticket-words="form.scanEnableTicketWords"
              v-model:scan-enable-mentions="form.scanEnableMentions"
              v-model:scan-strip-attributes="form.scanStripAttributes"
              :toggle-select-options="toggleSelectOptions"
              :provenance-label="provenanceLabel"
              :provenance-class="provenanceClass"
              :source-for="sourceFor"
              :scan-signal-words-error="errors.scan_signal_words"
              :scan-ticket-patterns-error="errors.scan_ticket_patterns"
              :signal-words-source="sourceFor('scan_signal_words')"
              :ticket-patterns-source="sourceFor('scan_ticket_patterns')"
              :inherited-signal-words="inheritedSignalWords"
              :inherited-ticket-patterns="inheritedTicketPatterns"
              @inherit="inheritList"
              @validate="validateField"
            />
          </div>
          <div class="config-section__item">
            <ConfigBranchAliasSection
              :description="branchAliasDescription"
              :is-global="isGlobal"
              v-model:type-entries="form.branchTypeAliases"
              v-model:status-entries="form.branchStatusAliases"
              v-model:priority-entries="form.branchPriorityAliases"
              :type-options="typeOptions"
              :status-options="statusOptions"
              :priority-options="priorityOptions"
              :type-error="errors.branch_type_aliases"
              :status-error="errors.branch_status_aliases"
              :priority-error="errors.branch_priority_aliases"
              :inherited="inheritedAliases"
              :provenance-label="provenanceLabel"
              :provenance-class="provenanceClass"
              :source-for="sourceFor"
              @add="addAliasEntry"
              @remove="removeAliasEntry"
              @clear="clearAliasField"
              @validate="validateField"
            />
          </div>
        </section>

        <section
          v-if="isGlobal"
          v-show="activeSection === 'appearance'"
          :id="`config-section-appearance`"
          class="config-section"
          data-section="appearance"
          :aria-label="sectionLabel('appearance')"
        >
          <h2 class="config-nav__sr">{{ sectionLabel('appearance') }}</h2>
          <div class="config-section__item">
            <ConfigAppearanceSection
              v-model:ui-theme="form.uiTheme"
              v-model:ui-name="form.uiName"
              v-model:ui-logo="form.uiLogo"
              v-model:ui-logo-dark="form.uiLogoDark"
              v-model:ui-icon="form.uiIcon"
              v-model:ui-theme-file="form.uiThemeFile"
              :errors="errors"
              :saved="{
                uiLogo: baseline?.uiLogo ?? '',
                uiLogoDark: baseline?.uiLogoDark ?? '',
                uiIcon: baseline?.uiIcon ?? '',
                uiThemeFile: baseline?.uiThemeFile ?? '',
              }"
              @validate="validateField"
            />
          </div>
        </section>

        <section
          v-show="activeSection === 'storage'"
          :id="`config-section-storage`"
          class="config-section"
          data-section="storage"
          :aria-label="sectionLabel('storage')"
        >
          <h2 class="config-nav__sr">{{ sectionLabel('storage') }}</h2>
          <div class="config-section__item">
            <ConfigGroup
              title="Attachments"
              :description="
                isGlobal
                  ? 'Where uploaded files are stored and how large they may be.'
                  : 'Override attachment storage for this project. Leave a field empty to inherit the global value.'
              "
            >
              <div class="field-grid" data-testid="config-attachments">
                <div class="field field--full">
                  <label class="field-label" for="config-attachments-dir">
                    <span>Attachments folder</span>
                    <span
                      v-if="sourceFor('attachments_dir')"
                      :class="['provenance', provenanceClass(sourceFor('attachments_dir'))]"
                      >{{ provenanceLabel(sourceFor('attachments_dir')) }}</span
                    >
                  </label>
                  <UiInput
                    id="config-attachments-dir"
                    v-model="form.attachmentsDir"
                    maxlength="512"
                    @blur="validateField('attachments_dir')"
                    :placeholder="
                      isGlobal
                        ? '@attachments'
                        : `Inherit global (${inspectData.global_effective?.attachments_dir || '@attachments'})`
                    "
                  />
                  <p class="field-hint">Relative paths resolve under .tasks; absolute paths are allowed.</p>
                  <p v-if="errors.attachments_dir" class="field-error">{{ errors.attachments_dir }}</p>
                </div>
                <div class="field">
                  <label class="field-label" for="config-attachments-max">
                    <span>Max upload size (MiB)</span>
                    <span
                      v-if="sourceFor('attachments_max_upload_mb')"
                      :class="['provenance', provenanceClass(sourceFor('attachments_max_upload_mb'))]"
                      >{{ provenanceLabel(sourceFor('attachments_max_upload_mb')) }}</span
                    >
                  </label>
                  <UiInput
                    id="config-attachments-max"
                    v-model="form.attachmentsMaxUploadMb"
                    type="number"
                    min="-1"
                    step="1"
                    inputmode="numeric"
                    @blur="validateField('attachments_max_upload_mb')"
                    :placeholder="
                      isGlobal
                        ? '10'
                        : `Inherit global (${inspectData.global_effective?.attachments_max_upload_mb ?? 10})`
                    "
                  />
                  <p class="field-hint">0 turns uploads off; -1 removes the limit.</p>
                  <p v-if="errors.attachments_max_upload_mb" class="field-error">
                    {{ errors.attachments_max_upload_mb }}
                  </p>
                </div>
              </div>
            </ConfigGroup>
          </div>

          <div class="config-section__item">
            <ConfigGroup
              title="Sync reports"
              :description="
                isGlobal
                  ? 'Reports written after each sync run. Remotes and field mappings are managed on the Sync page.'
                  : 'Override sync report settings for this project. Remotes and field mappings are managed on the Sync page.'
              "
            >
              <div class="field-grid" data-testid="config-sync-reports">
                <div class="field field--full">
                  <label class="field-label" for="config-sync-reports-dir">Reports folder</label>
                  <UiInput
                    id="config-sync-reports-dir"
                    v-model="form.syncReportsDir"
                    maxlength="512"
                    @blur="validateField('sync_reports_dir')"
                    :placeholder="
                      isGlobal
                        ? '@reports'
                        : `Inherit global (${inspectData.global_effective?.sync_reports_dir || '@reports'})`
                    "
                  />
                  <p class="field-hint">Relative paths resolve under .tasks. <a href="/sync">Open the Sync page</a></p>
                  <p v-if="errors.sync_reports_dir" class="field-error">{{ errors.sync_reports_dir }}</p>
                </div>
                <div class="cfg-toggles">
                  <ConfigToggleField
                    label="Write reports"
                    v-model="form.syncWriteReports"
                    :is-global="isGlobal"
                    description="Save a report file for every sync run."
                    :options="toggleSelectOptions('syncWriteReports')"
                  />
                </div>
              </div>
            </ConfigGroup>
          </div>
        </section>

        <section
          v-for="section in featureSections"
          v-show="activeSection === section.id"
          :id="`config-section-${section.id}`"
          :key="section.id"
          class="config-section"
          :data-section="section.id"
          :aria-label="section.label"
        >
          <h2 class="config-nav__sr">{{ section.label }}</h2>
          <div class="config-section__item">
            <component
              :is="section.component"
              :form="form"
              :active="activeSection === section.id"
              :is-global="isGlobal"
              :errors="errors"
              :global-effective="inspectData.global_effective"
              :source-for="sourceFor"
              :toggle-select-options="toggleSelectOptions"
              :provenance-label="provenanceLabel"
              :provenance-class="provenanceClass"
              @validate="validateField"
            />
          </div>
        </section>

        <section
          v-if="isGlobal"
          v-show="activeSection === 'sprints'"
          :id="`config-section-sprints`"
          class="config-section"
          data-section="sprints"
          :aria-label="sectionLabel('sprints')"
        >
          <h2 class="config-nav__sr">{{ sectionLabel('sprints') }}</h2>
          <div class="config-section__item">
            <ConfigSprintSection
              v-model:length="form.sprintLength"
              v-model:overdue-after="form.sprintOverdueAfter"
              v-model:capacity-points="form.sprintCapacityPoints"
              v-model:capacity-hours="form.sprintCapacityHours"
              v-model:notifications-enabled="form.sprintNotificationsEnabled"
              :errors="errors"
              :source-for="sourceFor"
              :provenance-label="provenanceLabel"
              :provenance-class="provenanceClass"
              @validate="validateField"
            />
          </div>
        </section>
      </div>
    </div>

    <div v-if="inspectData" class="floating-actions" role="region" aria-label="Save controls">
      <div class="floating-actions__buttons">
        <UiButton variant="primary" type="button" @click="save" :disabled="saveDisabledCombined">
          Save changes
        </UiButton>
        <UiButton variant="ghost" type="button" @click="resetAll" :disabled="saveDisabledCombined"> Reset </UiButton>
      </div>
      <div class="floating-actions__meta" aria-live="polite">
        <span v-if="saving" class="muted">Saving…</span>
        <span v-else-if="hasChanges" class="muted">You have unsaved changes.</span>
        <span v-else class="muted">Last updated {{ lastLoaded }}</span>
      </div>
    </div>

    <UiModal
      :open="createOpen"
      size="lg"
      aria-label="Create a project"
      :aria-labelledby="createTitleId"
      :aria-describedby="createDescId"
      :dismissible="!creatingProject"
      @close="closeCreateDialog"
    >
      <div class="dialog-card">
        <header class="dialog-header">
          <div>
            <h2 :id="createTitleId">Create a project</h2>
            <p :id="createDescId" class="muted">New projects inherit the global defaults shown below.</p>
          </div>
          <UiButton
            variant="ghost"
            icon-only
            type="button"
            aria-label="Close dialog"
            title="Close dialog"
            @click="closeCreateDialog"
            :disabled="creatingProject"
          >
            <IconGlyph name="close" />
          </UiButton>
        </header>
        <form class="dialog-form" @submit.prevent="submitCreateProject">
          <div class="field-grid">
            <div class="field">
              <label class="field-label" for="create-project-name">Project name</label>
              <UiInput id="create-project-name" v-model="createName" maxlength="100" placeholder="Marketing website" />
              <p v-if="createErrors.name" class="field-error">{{ createErrors.name }}</p>
            </div>
            <div class="field">
              <label class="field-label" for="create-project-prefix">Project prefix</label>
              <UiInput
                id="create-project-prefix"
                :modelValue="createPrefix"
                maxlength="64"
                @update:modelValue="handleCreatePrefixInput"
                placeholder="AUTO"
              />
              <p class="field-hint">Uppercase letters, numbers, hyphen or underscore.</p>
              <p v-if="createErrors.prefix" class="field-error">{{ createErrors.prefix }}</p>
            </div>
          </div>

          <div v-if="createError" class="alert alert-error">{{ createError }}</div>

          <section class="defaults-preview">
            <h3>Inherited defaults</h3>
            <p class="muted">These values will apply until you add project-specific overrides.</p>
            <div class="defaults-grid">
              <article v-for="section in defaultPreviewSections" :key="section.title" class="defaults-section">
                <h4>{{ section.title }}</h4>
                <ul>
                  <li v-for="item in section.items" :key="item.label">
                    <strong>{{ item.label }}:</strong> {{ item.value }}
                  </li>
                </ul>
              </article>
            </div>
          </section>

          <footer class="dialog-actions">
            <UiButton variant="ghost" type="button" @click="closeCreateDialog" :disabled="creatingProject"
              >Cancel</UiButton
            >
            <UiButton variant="primary" type="submit" :disabled="createDisabled">{{
              creatingProject ? 'Creating…' : 'Create project'
            }}</UiButton>
          </footer>
        </form>
      </div>
    </UiModal>

    <UiModal
      :open="discardPrompt !== null"
      size="sm"
      aria-label="Discard unsaved changes"
      @close="resolveDiscard(false)"
    >
      <div class="dialog-card discard-card" data-testid="config-discard-dialog">
        <h2>Discard unsaved changes?</h2>
        <p class="muted">{{ discardPrompt?.message }}</p>
        <footer class="dialog-actions">
          <UiButton variant="ghost" type="button" @click="resolveDiscard(false)">Keep editing</UiButton>
          <UiButton variant="danger" type="button" @click="resolveDiscard(true)">Discard changes</UiButton>
        </footer>
      </div>
    </UiModal>

    <UiModal
      :open="helpOpen"
      size="lg"
      aria-label="Configuration help"
      :aria-labelledby="helpTitleId"
      :aria-describedby="helpDescId"
      @close="helpOpen = false"
    >
      <div class="help-card">
        <header class="help-header">
          <div>
            <h2 :id="helpTitleId">Configuration help</h2>
            <p :id="helpDescId" class="muted">Highlights from the CLI docs plus handy tips for the UI editor.</p>
          </div>
          <UiButton
            variant="ghost"
            icon-only
            type="button"
            aria-label="Close dialog"
            title="Close dialog"
            @click="helpOpen = false"
          >
            <IconGlyph name="close" />
          </UiButton>
        </header>
        <div class="help-content">
          <section v-for="section in helpSections" :key="section.title">
            <h3>{{ section.title }}</h3>
            <ul>
              <li v-for="item in section.items" :key="item">{{ item }}</li>
            </ul>
          </section>
        </div>
      </div>
    </UiModal>
  </section>
</template>

<script setup lang="ts">
import { errorMessage } from '../utils/errors'
import PageHeader from '../components/PageHeader.vue'
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, useId, watch } from 'vue'
import { onBeforeRouteLeave, useRoute, useRouter } from 'vue-router'
import { api } from '../api/client'
import RulesChangedNotice from '../components/automation/RulesChangedNotice.vue'
import AutomationRulesEditor from '../components/AutomationRulesEditor.vue'
import ConfigAppearanceSection from '../components/ConfigAppearanceSection.vue'
import ConfigAutomationSection from '../components/ConfigAutomationSection.vue'
import ConfigBranchAliasSection from '../components/ConfigBranchAliasSection.vue'
import ConfigDefaultsSection from '../components/ConfigDefaultsSection.vue'
import ConfigGroup from '../components/ConfigGroup.vue'
import ConfigSearch from '../components/ConfigSearch.vue'
import ConfigPeopleSection from '../components/ConfigPeopleSection.vue'
import ConfigScanningSection from '../components/ConfigScanningSection.vue'
import ConfigServerSection from '../components/ConfigServerSection.vue'
import ConfigSprintSection from '../components/ConfigSprintSection.vue'
import ConfigTaxonomySection from '../components/ConfigTaxonomySection.vue'
import ConfigToggleField from '../components/ConfigToggleField.vue'
import ConfigWorkflowSection from '../components/ConfigWorkflowSection.vue'
import IconGlyph from '../components/IconGlyph.vue'
import SettingsChangedNotice from '../components/SettingsChangedNotice.vue'
import UiButton from '../components/UiButton.vue'
import UiInput from '../components/UiInput.vue'
import UiModal from '../components/UiModal.vue'
import UiSelect from '../components/UiSelect.vue'
import { showToast } from '../components/toast'
import './config-form.css'
import {
  useConfigForm,
  type AliasField,
  type BranchAliasEntry,
  type InheritingListField,
} from '../composables/useConfigForm'
import { useBeforeUnloadWarning } from '../composables/useBeforeUnloadWarning'
import { refreshCompletionPoliciesForScope } from '../composables/useCompletionPolicy'
import { useConfigScope } from '../composables/useConfigScope'
import { notifyProjectsChanged } from '../composables/useProjects'
import {
  dirtySections,
  errorSections,
  resolveSection,
  sectionsForScope,
  type ConfigSectionId,
} from '../utils/configSections'
import { mapToAliasEntries } from '../utils/configFieldRules'
import { featureConfigSections } from '../features/registry'
import HubScopeNote from '../components/HubScopeNote.vue'
import { formatProjectLabel } from '../utils/projectLabels'
import {
  detectPrefixConflict,
  normalizePrefixInput,
  suggestUniquePrefix,
  validateProjectName,
  validateProjectPrefix,
} from '../utils/projectPrefix'

const createTitleId = useId()
const createDescId = useId()
const helpTitleId = useId()
const helpDescId = useId()

const { projects, project, loading, error: loadError, inspectData, lastLoadedAt, reload } = useConfigScope()
const saving = ref(false)
const helpOpen = ref(false)
const saveError = ref<string | null>(null)
const saveWarnings = ref<string[]>([])
const saveInfoMessages = ref<string[]>([])
const automationError = ref<string | null>(null)
const error = computed(() => saveError.value ?? loadError.value)

const automationScopeYaml = ref('')
const automationEffectiveYaml = ref('')
const automationBaselineYaml = ref('')
// The version of the file behind the baseline; a save names it, and answers 409 when the file changed since.
const automationVersion = ref<string>()
const rulesConflict = ref<{ settingsSaved: boolean } | null>(null)
// The same for the settings and the scope's config file.
const configVersion = ref<string>()
const settingsConflict = ref<{ rulesUnsaved: boolean } | null>(null)
const automationSource = ref('built_in')
const automationScopeExists = ref(false)
const automationLoading = ref(false)

const createOpen = ref(false)
const creatingProject = ref(false)
const createName = ref('')
const createPrefix = ref('')
const createError = ref<string | null>(null)
const createErrors = reactive<{ name: string | null; prefix: string | null }>({ name: null, prefix: null })
const prefixEdited = ref(false)

const trimmedCreateName = computed(() => createName.value.trim())
const normalizedCreatePrefix = computed(() => normalizePrefixInput(createPrefix.value))

function extractDefaultPrefix(source: Record<string, unknown> | null | undefined): string {
  const prefix = source?.default_project
  return typeof prefix === 'string' ? prefix : ''
}

watch(normalizedCreatePrefix, (value) => {
  if (createPrefix.value !== value) {
    createPrefix.value = value
  }
})

function resetCreateDialog() {
  createName.value = ''
  createPrefix.value = ''
  createErrors.name = null
  createErrors.prefix = null
  createError.value = null
  prefixEdited.value = false
}

function openCreateDialog() {
  resetCreateDialog()
  const defaultPrefix = extractDefaultPrefix(inspectData.value?.global_effective)
  if (defaultPrefix) {
    createPrefix.value = normalizePrefixInput(defaultPrefix)
  }
  createOpen.value = true
}

function closeCreateDialog() {
  if (creatingProject.value) return
  createOpen.value = false
  resetCreateDialog()
}

function handleCreatePrefixInput(value: string) {
  const normalized = normalizePrefixInput(value)
  if (normalized !== createPrefix.value) {
    createPrefix.value = normalized
  }
  prefixEdited.value = true
  createErrors.prefix = null
}

watch(createName, (value) => {
  if (!createOpen.value) return
  createErrors.name = null
  if (prefixEdited.value) return
  const trimmed = value.trim()
  if (!trimmed) {
    createPrefix.value = ''
    createErrors.prefix = null
    return
  }
  createPrefix.value = suggestUniquePrefix(trimmed, projects.value)
  createErrors.prefix = null
})

const createDisabled = computed(() => {
  if (creatingProject.value) return true
  if (!trimmedCreateName.value) return true
  if (!normalizedCreatePrefix.value) return true
  if (createErrors.name || createErrors.prefix) return true
  return false
})

async function submitCreateProject() {
  if (creatingProject.value) return
  createError.value = null
  const nameError = validateProjectName(trimmedCreateName.value, projects.value)
  createErrors.name = nameError

  const prefixValue = normalizedCreatePrefix.value
  let prefixError = validateProjectPrefix(prefixValue)
  if (!prefixError) {
    prefixError = detectPrefixConflict(prefixValue, projects.value)
  }
  createErrors.prefix = prefixError

  if (createErrors.name || createErrors.prefix) {
    return
  }

  creatingProject.value = true
  try {
    const created = await api.createProject({ name: trimmedCreateName.value, prefix: prefixValue })
    showToast(`Created project ${created.name}`)
    createOpen.value = false
    resetCreateDialog()
    // Refresh every live useProjects snapshot (this page plus always-mounted
    // consumers like the task panel) so the new project appears without a reload.
    await notifyProjectsChanged()
    project.value = created.prefix
    await reload(created.prefix)
  } catch (err: unknown) {
    createError.value = errorMessage(err) || (typeof err === 'string' ? err : 'Unexpected error')
  } finally {
    creatingProject.value = false
  }
}

const {
  sections,
  form,
  baseline,
  errors,
  isGlobal,
  currentProject,
  tagSuggestions,
  statusOptions,
  priorityOptions,
  typeOptions,
  statusSuggestions,
  prioritySuggestions,
  typeSuggestions,
  effectiveDoneLabels,
  doneStatesAutomaticLabel,
  doneStatesEffectiveSummary,
  peopleDescription,
  workflowDescription,
  taxonomyDescription,
  projectOverviewDescription,
  automationDescription,
  scanningDescription,
  branchAliasDescription,
  isDirty,
  toggleSelectOptions,
  provenanceLabel,
  provenanceClass,
  sourceFor,
  addAliasEntry,
  removeAliasEntry,
  addTagColor,
  removeTagColor,
  clearAliasField,
  validateField,
  validateAll,
  snapshotForm,
  clearErrors,
  populateForm,
  resetForm,
  buildPayload,
} = useConfigForm({ project, projects, inspectData, saving })

const saveDisabledCombined = computed(() => saving.value || !hasChanges.value)

/** An empty list inherits in project scope, unless the project stores it as empty, which means none. */
function emptyInherits(field: InheritingListField | AliasField): boolean {
  return !!inspectData.value && !isGlobal.value && !form[`${field}StoredEmpty`]
}

/** Drops the project's stored empty list on the next save. */
function inheritList(field: InheritingListField) {
  form[`${field}StoredEmpty`] = false
}

/** What an empty list inherits; null where empty means none. */
function inheritedList(
  field: InheritingListField,
  key: 'default_tags' | 'scan_signal_words' | 'scan_ticket_patterns',
): string[] | null {
  return emptyInherits(field) ? (inspectData.value?.global_effective?.[key] ?? []) : null
}

const inheritedTags = computed(() => inheritedList('defaultTags', 'default_tags'))
const inheritedSignalWords = computed(() => inheritedList('scanSignalWords', 'scan_signal_words'))
const inheritedTicketPatterns = computed(() => inheritedList('scanTicketPatterns', 'scan_ticket_patterns'))

const inheritedAliases = computed(() => {
  const keys = [
    ['branchTypeAliases', 'branch_type_aliases'],
    ['branchStatusAliases', 'branch_status_aliases'],
    ['branchPriorityAliases', 'branch_priority_aliases'],
  ] as const
  return Object.fromEntries(
    keys
      .filter(([field]) => emptyInherits(field))
      .map(([, key]) => [key, mapToAliasEntries(inspectData.value?.global_effective?.[key])] as const),
  ) as Partial<Record<(typeof keys)[number][1], BranchAliasEntry[]>>
})

function formatValue(value: string | null | undefined): string {
  if (value === undefined || value === null) return '—'
  const trimmed = String(value).trim()
  return trimmed.length ? trimmed : '—'
}

function formatList(values: string[] | null | undefined): string {
  if (!values || values.length === 0) return '—'
  if (values.includes('*')) return 'All (*)'
  if (values.length > 6) {
    const preview = values.slice(0, 6).join(', ')
    const remaining = values.length - 6
    return `${preview}, +${remaining} more`
  }
  return values.join(', ')
}

function formatBool(value: boolean | null | undefined): string {
  if (value === null || value === undefined) return '—'
  return value ? 'Enabled' : 'Disabled'
}

const defaultPreviewSections = computed(() => {
  const global = inspectData.value?.global_effective
  if (!global) return [] as Array<{ title: string; items: Array<{ label: string; value: string }> }>
  const aliasCounts = {
    type: Object.keys(global.branch_type_aliases ?? {}).length,
    status: Object.keys(global.branch_status_aliases ?? {}).length,
    priority: Object.keys(global.branch_priority_aliases ?? {}).length,
  }
  const aliasTotal = aliasCounts.type + aliasCounts.status + aliasCounts.priority

  return [
    {
      title: 'Workflow defaults',
      items: [
        { label: 'Project prefix', value: formatValue(extractDefaultPrefix(global)) },
        { label: 'Default priority', value: formatValue(global.default_priority) },
        { label: 'Default status', value: formatValue(global.default_status) },
      ],
    },
    {
      title: 'People & taxonomy',
      items: [
        { label: 'Default reporter', value: formatValue(global.default_reporter) },
        { label: 'Default assignee', value: formatValue(global.default_assignee) },
        { label: 'Default tags', value: formatList(global.default_tags) },
        { label: 'Custom fields', value: formatList(global.custom_fields) },
      ],
    },
    {
      title: 'Workflow pools',
      items: [
        { label: 'Issue states', value: formatList(global.issue_states) },
        { label: 'Issue types', value: formatList(global.issue_types) },
        { label: 'Issue priorities', value: formatList(global.issue_priorities) },
      ],
    },
    {
      title: 'Automation',
      items: [
        { label: 'Auto set reporter', value: formatBool(global.auto_set_reporter) },
        { label: 'Auto assign on status', value: formatBool(global.auto_assign_on_status) },
        { label: 'Auto codeowners assign', value: formatBool(global.auto_codeowners_assign) },
        { label: 'Auto tags from path', value: formatBool(global.auto_tags_from_path) },
      ],
    },
    {
      title: 'Scanning & aliases',
      items: [
        { label: 'Scan signal words', value: formatList(global.scan_signal_words) },
        { label: 'Mentions detection', value: formatBool(global.scan_enable_mentions) },
        { label: 'Strip attributes', value: formatBool(global.scan_strip_attributes) },
        { label: 'Branch aliases', value: `${aliasTotal} total mappings` },
      ],
    },
  ]
})

const helpSections = [
  {
    title: 'Scope & precedence',
    items: [
      'Global defaults live in .tasks/config.yml and feed every project unless overridden.',
      'Project overrides win over global, but blank fields always inherit from the higher scope.',
      'CLI flags and environment variables still beat everything else for the running command.',
    ],
  },
  {
    title: 'Editing tips',
    items: [
      'Use the chips inputs to manage lists—press Enter to confirm each value.',
      'Clearing a list in a project scope removes the override and falls back to global.',
      'Statuses, types, and priorities here shape every workflow menu across the app.',
    ],
  },
  {
    title: 'Validation rules',
    items: [
      'Ports must be >= 1024.',
      'Prefixes accept A-Z, 0-9, - or _.',
      'Tags and custom fields are limited to 50 characters each.',
    ],
  },
  {
    title: 'Need more?',
    items: [
      'Run “lotar config help” or check docs/help/config.md for canonical YAML layouts.',
      'Use “lotar config validate” to lint files after bulk edits.',
    ],
  },
]

const serverPortSource = computed(() => sourceFor('server_port'))
const serverPortSourceLabel = computed(() => provenanceLabel(serverPortSource.value))
const serverPortSourceClass = computed(() => provenanceClass(serverPortSource.value))

async function handleReload() {
  saveError.value = null
  saveWarnings.value = []
  saveInfoMessages.value = []
  await reload()
  await loadAutomation()
}

/** Load the rules again after a conflict; other unsaved settings stay. */
async function reloadRules() {
  if (
    automationDirty.value &&
    !(await confirmDiscard('Reloading the rules discards your rule changes. Other settings you have not saved stay.'))
  )
    return
  await (isDirty.value ? loadAutomation() : handleReload())
}

/** Load the settings again after a conflict, and the rules with them. */
async function reloadSettings() {
  const edits = automationDirty.value ? 'your unsaved changes, also those to the rules' : 'your unsaved changes'
  if (await confirmDiscard(`Reloading the settings discards ${edits}.`)) await handleReload()
}

async function loadAutomation() {
  automationLoading.value = true
  automationError.value = null
  try {
    const response = await api.inspectAutomation(isGlobal.value ? undefined : project.value)
    automationScopeYaml.value = response.scope_yaml || ''
    automationEffectiveYaml.value = response.effective_yaml || ''
    automationBaselineYaml.value = response.scope_yaml || ''
    automationVersion.value = response.version
    rulesConflict.value = null
    automationSource.value = response.source
    automationScopeExists.value = response.scope_exists
  } catch (err: unknown) {
    automationError.value = errorMessage(err) || (typeof err === 'string' ? err : 'Unexpected error')
  } finally {
    automationLoading.value = false
  }
}

const automationDirty = computed(() => automationScopeYaml.value !== automationBaselineYaml.value)
const hasChanges = computed(() => isDirty.value || automationDirty.value)

// ---- Section navigation (DEV-19) -------------------------------------------
// Every section stays mounted (v-show), so switching sections never loses
// unsaved values; the URL carries ?section= next to ?project=.
const route = useRoute()
const router = useRouter()
const featureSections = featureConfigSections.value
const visibleSections = computed(() => sectionsForScope(isGlobal.value, sections))
const activeSection = computed<ConfigSectionId>(() => resolveSection(route.query.section, isGlobal.value, sections))

function sectionLabel(id: ConfigSectionId) {
  return sections.find((section) => section.id === id)?.label ?? id
}

function sectionHref(id: ConfigSectionId) {
  return router.resolve({ query: { ...route.query, section: id } }).href
}

function selectSection(id: ConfigSectionId) {
  if (id === activeSection.value && route.query.section === id) return
  void router.replace({ query: { ...route.query, section: id } })
}

// DEV-166: the settings search opens the section of the picked setting.
const configMainRef = ref<HTMLElement | null>(null)
async function openSearchSection(id: ConfigSectionId) {
  if (id !== activeSection.value || route.query.section !== id) {
    await router.replace({ query: { ...route.query, section: id } })
  }
  await nextTick()
}

// Keep the active entry visible in the scrolling tab strip at phone width.
watch(
  [activeSection, () => !!inspectData.value],
  async ([id, ready]) => {
    if (!ready) return
    await nextTick()
    const link = document.querySelector<HTMLElement>(`.config-nav [data-section-link="${id}"]`)
    link?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' })
  },
  { immediate: true },
)

const sectionDirtyIds = computed(() => {
  const dirty = dirtySections(snapshotForm(), baseline.value, sections)
  if (automationDirty.value) dirty.add('automation')
  return dirty
})
const sectionErrorIds = computed(() => errorSections(errors, sections))

// ---- Unsaved-change guards --------------------------------------------------
type DiscardPrompt = { message: string; resolve: (discard: boolean) => void }
const discardPrompt = ref<DiscardPrompt | null>(null)
const scopeSelectKey = ref(0)

function confirmDiscard(message: string): Promise<boolean> {
  if (!hasChanges.value) return Promise.resolve(true)
  discardPrompt.value?.resolve(false)
  return new Promise((resolve) => {
    discardPrompt.value = { message, resolve }
  })
}

function resolveDiscard(discard: boolean) {
  const prompt = discardPrompt.value
  discardPrompt.value = null
  prompt?.resolve(discard)
}

async function requestScope(next: string) {
  if (next === project.value) return
  const label = next ? projects.value.find((p) => p.prefix === next)?.name || next : 'Global defaults'
  if (await confirmDiscard(`Switching to ${label} discards the changes you have not saved.`)) {
    project.value = next
  } else {
    // Re-render the select so it shows the scope that is still active.
    scopeSelectKey.value += 1
  }
}

onBeforeRouteLeave(() => confirmDiscard('Leaving this page discards the changes you have not saved.'))

useBeforeUnloadWarning(() => hasChanges.value)
onBeforeUnmount(() => discardPrompt.value?.resolve(false))

const automationSourceLabel = computed(() => {
  switch (automationSource.value) {
    case 'project':
      return 'project automation.yml'
    case 'home':
      return 'home automation.yml'
    case 'global':
      return 'global automation.yml'
    case 'instance':
      return "the instance's shared automation.yml"
    default:
      return 'built-in defaults'
  }
})

const automationRulesDescription = computed(() =>
  isGlobal.value
    ? 'Automation rules live in automation.yml alongside your global config.'
    : 'Project rules override global and home automation rules for this project.',
)

function resetAll() {
  resetForm()
  automationScopeYaml.value = automationBaselineYaml.value
  automationError.value = null
  rulesConflict.value = null
  settingsConflict.value = null
}

async function save() {
  const payload = buildPayload()
  const hasConfigChanges = Object.keys(payload).length > 0
  if (hasConfigChanges && !validateAll()) {
    showToast('Fix validation errors before saving.')
    const failing = visibleSections.value.find((section) => sectionErrorIds.value.has(section.id))
    if (failing) selectSection(failing.id)
    return
  }
  if (!hasConfigChanges && !automationDirty.value) {
    showToast('No changes to save.')
    return
  }
  saving.value = true
  saveError.value = null
  saveWarnings.value = []
  saveInfoMessages.value = []
  rulesConflict.value = null
  settingsConflict.value = null
  const rulesEdited = automationDirty.value
  let settingsSaved = false
  let rulesSaved = false
  try {
    if (hasConfigChanges) {
      const result = await api.setConfig({
        values: payload,
        project: isGlobal.value ? undefined : project.value,
        global: isGlobal.value,
        expected_version: configVersion.value,
      })
      // Saved, whatever becomes of the rules: the next save builds on it.
      settingsSaved = true
      configVersion.value = result.version
      baseline.value = snapshotForm()
      // DEV-21: refresh (not clear) the per-project completion policy caches for
      // the touched scope — global saves affect every cached project policy,
      // project saves only their own prefix. Keeps same-tab consumers on fresh
      // policies immediately; the config_updated SSE event is coalesced by the
      // refresh dedupe window instead of finding an emptied cache.
      void refreshCompletionPoliciesForScope(isGlobal.value ? '' : project.value)
      saveWarnings.value.push(...(result.warnings || []))
      saveInfoMessages.value.push(...(result.info || []))

      if (result.errors && result.errors.length) {
        throw new Error(result.errors.join('\n'))
      }
    }

    if (automationDirty.value) {
      const result = await api.setAutomation({
        yaml: automationScopeYaml.value,
        project: isGlobal.value ? undefined : project.value,
        expected_version: automationVersion.value,
      })
      rulesSaved = true
      saveWarnings.value.push(...(result.warnings || []))
      saveInfoMessages.value.push(...(result.info || []))
      if (result.errors && result.errors.length) {
        throw new Error(result.errors.join('\n'))
      }
    }

    if (saveWarnings.value.length) {
      showToast('Configuration saved with warnings', 'Config saved')
    } else {
      showToast('Configuration saved')
    }

    await reload()
    await loadAutomation()
    saveError.value = null
  } catch (err: unknown) {
    const settingsRefused = hasConfigChanges && !settingsSaved
    if ((err as { status?: number } | null)?.status === 409) {
      if (settingsRefused) settingsConflict.value = { rulesUnsaved: rulesEdited }
      else rulesConflict.value = { settingsSaved }
      return
    }
    const message = errorMessage(err) || (typeof err === 'string' ? err : 'Unexpected error')
    if (hasConfigChanges && rulesEdited && !rulesSaved) {
      saveError.value = settingsSaved
        ? `Your settings were saved, your automation rules were not: ${message}`
        : `Neither your settings nor your automation rules were saved: ${message}`
    } else {
      saveError.value = message
    }
    saveWarnings.value = []
    saveInfoMessages.value = []
  } finally {
    saving.value = false
  }
}

const lastLoaded = computed(() => {
  if (!lastLoadedAt.value) return 'just now'
  return lastLoadedAt.value.toLocaleTimeString()
})

watch(
  inspectData,
  async (data) => {
    if (!data) return
    populateForm(data)
    configVersion.value = data.version
    settingsConflict.value = null
    baseline.value = snapshotForm()
    clearErrors()
    saveError.value = null
    // A save loads them itself: a second, later answer would replace the next edit.
    if (!saving.value) await loadAutomation()
  },
  { immediate: true },
)
</script>

<style scoped>
.config-page {
  --field-height: var(--control-height);
  --config-control-height: var(--field-height);
  display: flex;
  flex-direction: column;
  gap: 16px;
  /* Room for the floating save bar so it never covers the last field. */
  padding-bottom: 120px;
}

.new-project-button {
  font-weight: 600;
  height: var(--field-height);
  padding: 0 var(--space-4, 1rem);
  gap: var(--space-2, 0.5rem);
}

.new-project-button:hover {
  background: var(--color-accent);
  color: var(--color-accent-contrast);
  border-color: transparent;
}

.new-project-button:hover .icon-glyph {
  color: inherit;
}

.alert {
  padding: 12px 16px;
  border-radius: var(--radius-base);
}

.alert-error {
  background: color-mix(in oklab, var(--color-danger) 12%, transparent);
  border: 1px solid color-mix(in oklab, var(--color-danger) 45%, transparent);
}

.alert-info {
  background: color-mix(in oklab, var(--color-info) 12%, transparent);
  border: 1px solid color-mix(in oklab, var(--color-info) 35%, transparent);
}

.alert-info.subtle {
  background: color-mix(in oklab, var(--color-info) 8%, transparent);
  border-style: dashed;
}

.alert-warning {
  background: color-mix(in oklab, var(--color-warning) 14%, transparent);
  border: 1px solid color-mix(in oklab, var(--color-warning) 45%, transparent);
}

.alert-title {
  font-weight: 600;
  margin-bottom: 6px;
}

/* Section navigation (DEV-19): sticky menu beside one visible section. */
.config-body {
  display: grid;
  grid-template-columns: 200px minmax(0, 1fr);
  gap: 20px;
  align-items: start;
}

.config-nav {
  position: sticky;
  top: 16px;
}

.config-nav__list {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.config-nav__link {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 8px 12px;
  border-radius: var(--radius-md, 0.375rem);
  color: var(--color-fg);
  text-decoration: none;
  font-weight: 500;
  white-space: nowrap;
}

.config-nav__link:hover {
  background: color-mix(in oklab, var(--color-fg) 6%, transparent);
}

.config-nav__link:focus-visible {
  outline: none;
  box-shadow: var(--focus-ring);
}

.config-nav__link--active {
  background: color-mix(in oklab, var(--color-accent) 14%, transparent);
  color: var(--color-fg);
  font-weight: 600;
}

.config-nav__badge {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex: none;
}

.config-nav__badge--dirty {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: var(--color-accent);
}

.config-nav__badge--error {
  min-width: 18px;
  height: 18px;
  border-radius: var(--radius-pill);
  background: var(--color-danger);
  color: var(--color-danger-contrast);
  font-size: 12px;
  font-weight: 700;
}

.config-nav__sr {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip: rect(0 0 0 0);
  white-space: nowrap;
}

.config-main {
  min-width: 0;
}

/* Dimmed only when the wait is long enough to notice. */
.config-main[inert],
.config-section__item[inert] {
  opacity: 0.55;
  transition: opacity 0.15s 0.3s;
}

.config-section {
  display: flex;
  flex-direction: column;
  gap: 16px;
  max-width: 880px;
}

.config-section__item {
  min-width: 0;
}

.discard-card h2 {
  margin: 0 0 8px;
  font-size: 18px;
}

@media (max-width: 960px) {
  .config-body {
    grid-template-columns: minmax(0, 1fr);
    gap: 12px;
  }

  .config-nav {
    position: sticky;
    top: 0;
    z-index: 2;
    margin: 0 -4px;
    padding: 4px;
    background: var(--color-bg, var(--bg));
    overflow-x: auto;
    scrollbar-width: thin;
  }

  .config-nav__list {
    flex-direction: row;
    gap: 4px;
  }
}

.dialog-form .field {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.dialog-form .field :deep(.input) {
  height: var(--field-height);
  padding: calc(var(--space-2) - 4px) var(--space-3);
  box-sizing: border-box;
}

.dialog-form .field :deep(.ui-select) {
  height: var(--field-height);
  padding: calc(var(--space-2) - 4px) calc(var(--space-3) + 16px) calc(var(--space-2) - 4px) var(--space-3);
  box-sizing: border-box;
}

.dialog-form .field-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
  gap: 12px;
}

.dialog-form .field-label {
  display: flex;
  align-items: center;
  gap: 8px;
  font-weight: 600;
}

.dialog-form .field-error {
  color: var(--color-danger-strong);
  font-size: 12px;
}

.dialog-form .field-hint {
  color: var(--color-muted);
  font-size: 12px;
}

.floating-actions {
  position: fixed;
  bottom: 28px;
  right: 28px;
  display: inline-flex;
  align-items: center;
  gap: 16px;
  padding: 14px 18px;
  border-radius: var(--radius-lg);
  border: 1px solid var(--color-border);
  background: color-mix(in oklab, var(--color-surface-contrast) 92%, transparent);
  box-shadow: var(--shadow-md);
  z-index: var(--z-floating-actions);
}

.floating-actions__buttons {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
}

.floating-actions__meta {
  font-size: 12px;
  color: var(--color-muted);
  white-space: nowrap;
}

@media (max-width: 720px) {
  .floating-actions {
    left: 16px;
    right: 16px;
    bottom: 16px;
    flex-wrap: wrap;
    justify-content: space-between;
  }

  .floating-actions__meta {
    white-space: normal;
  }
}

/* Dialog shells are provided by UiModal; these are content layout only. */
.dialog-card {
  display: flex;
  flex-direction: column;
  gap: 20px;
}

.dialog-header {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 16px;
}

.dialog-form {
  display: flex;
  flex-direction: column;
  gap: 20px;
}

.defaults-preview {
  display: flex;
  flex-direction: column;
  gap: 12px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-lg);
  padding: 16px;
  background: color-mix(in oklab, var(--color-surface) 92%, transparent);
}

.defaults-grid {
  display: grid;
  gap: 12px;
  grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
}

.defaults-section {
  display: flex;
  flex-direction: column;
  gap: 8px;
  font-size: 13px;
}

.defaults-section h4 {
  margin: 0;
  font-size: 14px;
}

.defaults-section ul {
  list-style: none;
  padding: 0;
  margin: 0;
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.defaults-section strong {
  font-weight: 600;
}

.dialog-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}

.help-card {
  display: flex;
  flex-direction: column;
}

.help-header {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 16px;
  margin-bottom: 16px;
}

.help-content section + section {
  margin-top: 16px;
}

.help-content h3 {
  margin-bottom: 6px;
}

.help-content ul {
  margin: 0;
  padding-left: 18px;
  color: var(--color-muted);
}
</style>
