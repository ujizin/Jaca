import SwiftUI
import AppKit
import Lemonade

/// The override library. A browsing surface, so a popover (like `NetworkAppPicker`), not a sheet.
///
/// Precedence is list order — a firewall table, not a specificity score — so the winner is always
/// visible and "move this rule up" is a one-click fix.
struct OverridesPopover: View {
    @Bindable var session: NetworkSession
    @Bindable var overrides: OverridesModel
    /// Asks the network tab to open the editor. The popover doesn't present it itself: a sheet
    /// attached to a popover's window doesn't block the main window, and clicking the main window
    /// closes the popover out from under the sheet — after which dismissing the editor left its
    /// dimming layer stuck over the window.
    let onEdit: (OverrideDraft) -> Void

    /// The group whose name is in a text field, and that text.
    @State private var renamingGroupID: UUID?
    @State private var groupName = ""
    @FocusState private var groupNameFocused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header
            Divider().overlay(LemonadeTheme.colors.border.borderNeutralLow)

            Group {
                if isEmpty {
                    emptyState
                } else {
                    rulesList
                }
            }
            .animation(.easeInOut(duration: 0.2), value: isEmpty)

            Divider().overlay(LemonadeTheme.colors.border.borderNeutralLow)
            footer
        }
        .frame(width: 380)
        .background(LemonadeTheme.colors.background.bgDefault)
        .task { await session.refreshDeviceProxyState() }
    }

    // MARK: - Header

    private var header: some View {
        HStack(spacing: LemonadeTheme.spaces.spacing200) {
            LemonadeUi.Text("Overrides", textStyle: LemonadeTypography.shared.headingXSmall,
                            color: LemonadeTheme.colors.content.contentPrimary)
            Spacer()
            // The master switch: "let me see the real thing for a second".
            LemonadeUi.Switch(checked: overrides.masterEnabled) { newValue in
                withAnimation(.easeInOut(duration: 0.2)) { overrides.masterEnabled = newValue }
            }
            .help(overrides.masterEnabled
                  ? "Pause all overrides — rules stay saved"
                  : "Resume overrides")
        }
        .padding(.horizontal, LemonadeTheme.spaces.spacing300)
        .padding(.vertical, LemonadeTheme.spaces.spacing200)
    }

    // MARK: - List

    private var isEmpty: Bool { overrides.rules.isEmpty && overrides.groups.isEmpty }

    /// What every row reads from the group tree, worked out once per render: the popover
    /// re-renders on every override hit.
    private struct ListContext {
        /// Groups whose switch, and every switch above it, is on.
        let activeGroups: Set<UUID>
        /// Every group by its path, in display order, for the Move to group menus.
        let groupChoices: [OverrideGroupChoice]
    }

    /// The groups as a tree, each open group with the groups inside it and then its own rules,
    /// and the rules in no group last. Precedence is this order, top to bottom. Drag a rule or a
    /// group onto a group row, or onto a row inside a group, to move it into that group. Drop it
    /// on a rule in no group to move it to the top level.
    private var rulesList: some View {
        let rows = OverrideListRow.rows(overrides.tree, expanded: overrides.expandedGroups)
        let groups = overrides.groups
        let context = ListContext(
            activeGroups: OverrideGrouping.activeGroupIDs(groups),
            groupChoices: groups.map { OverrideGroupChoice(id: $0.id, title: OverrideGrouping.path(of: $0.id, in: groups)) })
        return ScrollView {
            VStack(spacing: 0) {
                ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
                    VStack(spacing: 0) {
                        if index > 0 { divider }
                        switch row {
                        case .group(let node, let depth, let position, let siblings):
                            groupRow(node, depth: depth, position: position, siblings: siblings, context: context)
                        case .rule(let rule, let depth, let position, let count):
                            ruleRow(rule, depth: depth, position: position, count: count, context: context)
                        case .empty(_, let depth):
                            emptyGroupRow(depth: depth)
                        }
                    }
                    // Each row is its own drop target, so a drop lands in the group the row is
                    // in (or, on a group row, in that group).
                    .background(dropHighlight(dropTarget == row.id))
                    .dropDestination(for: String.self) { items, _ in
                        drop(items, into: row.dropParent)
                    } isTargeted: { targeted in
                        setDropTarget(row.id, targeted)
                    }
                    .transition(.opacity.combined(with: .move(edge: .top)))
                }
            }
            // In daemon mode the edit lands later, from jacad's state, outside the button's
            // `withAnimation`: animate list changes whenever they arrive.
            .animation(.easeInOut(duration: 0.2), value: overrides.rules)
            .animation(.easeInOut(duration: 0.2), value: overrides.groups)
            .animation(.easeInOut(duration: 0.2), value: overrides.expandedGroups)
            .animation(.easeInOut(duration: 0.15), value: dropTarget)
        }
        .frame(maxHeight: 320)
    }

    private var divider: some View {
        Divider().overlay(LemonadeTheme.colors.border.borderNeutralLow)
    }

    /// One rule. `position` is its place among its group's own rules, where Move up and Move
    /// down keep it.
    private func ruleRow(_ rule: OverrideRule, depth: Int, position: Int, count: Int,
                         context: ListContext) -> some View {
        let active = OverrideGrouping.isActive(rule, groups: overrides.groups, activeGroups: context.activeGroups)
        return OverrideRuleRow(
            rule: rule,
            active: active,
            depth: depth,
            hitCount: overrides.hitCount(for: rule.id),
            diagnostic: overrides.diagnostic(for: rule.id),
            blockedReason: blockedReason(for: rule, active: active),
            masterEnabled: overrides.masterEnabled,
            groupChoices: context.groupChoices,
            onToggle: { enabled in
                withAnimation(.easeInOut(duration: 0.2)) {
                    overrides.setEnabled(enabled, for: rule.id)
                }
            },
            onEdit: { onEdit(.existing(rule)) },
            // A rule moves inside its own group; "Move to group" takes it to another.
            onMoveUp: position > 0 ? {
                withAnimation(.easeInOut(duration: 0.2)) { overrides.move(rule.id, by: -1) }
            } : nil,
            onMoveDown: position < count - 1 ? {
                withAnimation(.easeInOut(duration: 0.2)) { overrides.move(rule.id, by: 1) }
            } : nil,
            onMoveToGroup: { groupID in moveRule(rule.id, to: groupID) },
            onDuplicate: { overrides.duplicate(rule.id) },
            onDelete: {
                withAnimation(.easeInOut(duration: 0.28)) { overrides.remove(rule.id) }
            }
        )
        .draggable(OverrideDragItem.rule(rule.id).text) {
            dragPreview(rule.displayName, systemImage: "bolt")
        }
    }

    // MARK: - Groups

    /// One group. Like a rule row, **no whole-row tap gesture**: the chevron and name are one
    /// button, which opens or closes the group, and the switch is a sibling. `position` is its
    /// place among the groups with the same parent.
    private func groupRow(_ node: OverrideGrouping.Node, depth: Int, position: Int, siblings: Int,
                          context: ListContext) -> some View {
        let group = node.group
        let expanded = overrides.expandedGroups.contains(group.id)
        let hasContent = !node.rules.isEmpty || !node.children.isEmpty
        return VStack(spacing: 0) {
            groupHeader(node, depth: depth, position: position, siblings: siblings, context: context,
                        expanded: expanded, hasContent: hasContent)
            if pendingDeleteGroupID == group.id {
                deleteConfirmation(group, depth: depth)
                    .transition(.opacity.combined(with: .move(edge: .top)))
            }
        }
        .animation(.easeInOut(duration: 0.2), value: pendingDeleteGroupID)
    }

    private func groupHeader(_ node: OverrideGrouping.Node, depth: Int, position: Int, siblings: Int,
                             context: ListContext, expanded: Bool, hasContent: Bool) -> some View {
        let group = node.group
        return HStack(spacing: LemonadeTheme.spaces.spacing200) {
            if renamingGroupID == group.id {
                // Outside the button, so a click in the field doesn't close the group.
                HStack(spacing: 6) {
                    groupIcons(expanded: expanded)
                    TextField("Group name", text: $groupName)
                        .textFieldStyle(.plain)
                        .font(.system(size: 12, weight: .medium))
                        .focused($groupNameFocused)
                        .onSubmit { commitRename() }
                        .onExitCommand { renamingGroupID = nil }
                        .onChange(of: groupNameFocused) { _, focused in
                            if !focused { commitRename() }
                        }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            } else {
                Button {
                    withAnimation(.easeInOut(duration: 0.2)) { toggleExpanded(group.id) }
                } label: {
                    HStack(spacing: 6) {
                        groupIcons(expanded: expanded)
                        Text(group.name.isEmpty ? "Untitled group" : group.name)
                            .font(.system(size: 12, weight: .medium))
                            .foregroundStyle(LemonadeTheme.colors.content.contentPrimary)
                            .lineLimit(1)
                        Text("\(node.ruleCount)")
                            .font(.system(size: 10, weight: .medium))
                            .foregroundStyle(LemonadeTheme.colors.content.contentTertiary)
                            .contentTransition(.numericText())
                            .help("Overrides in this group and in the groups inside it")
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(expanded ? "Hide the overrides in this group" : "Show the overrides in this group")
            }

            LemonadeUi.Switch(checked: group.enabled,
                              onCheckedChange: { enabled in
                                  withAnimation(.easeInOut(duration: 0.2)) {
                                      overrides.setEnabled(enabled, forGroup: group.id)
                                  }
                              },
                              enabled: overrides.masterEnabled)
                .help(group.enabled
                      ? "Turn off every override in this group"
                      : "Turn on this group's overrides")
        }
        .padding(.leading, LemonadeTheme.spaces.spacing300 + OverrideRuleRow.indent(depth))
        .padding(.trailing, LemonadeTheme.spaces.spacing300)
        .padding(.vertical, LemonadeTheme.spaces.spacing200)
        .opacity(context.activeGroups.contains(group.id) && overrides.masterEnabled ? 1 : 0.45)
        .animation(.easeInOut(duration: 0.2), value: expanded)
        .animation(.easeInOut(duration: 0.2), value: group.enabled)
        .draggable(OverrideDragItem.group(group.id).text) {
            dragPreview(group.name.isEmpty ? "Untitled group" : group.name, systemImage: "folder")
        }
        .contextMenu {
            Button("Rename group…") { startRename(group) }
            Button("New override in group") {
                var rule = OverrideEditorSheet.blankRule(seedHost: seedHost)
                rule.groupID = group.id
                overrides.expandedGroups.insert(group.id)
                onEdit(.new(rule))
            }
            Button("New group in group") { newGroup(in: group.id) }
            if position > 0 {
                Button("Move up") {
                    withAnimation(.easeInOut(duration: 0.2)) { overrides.moveGroup(group.id, by: -1) }
                }
            }
            if position < siblings - 1 {
                Button("Move down") {
                    withAnimation(.easeInOut(duration: 0.2)) { overrides.moveGroup(group.id, by: 1) }
                }
            }
            groupParentMenu(group, choices: context.groupChoices)
            Divider()
            // Like a directory: the groups and overrides inside it go too, so a group with
            // something in it asks first.
            Button(hasContent ? "Delete group and everything in it…" : "Delete group", role: .destructive) {
                if hasContent {
                    pendingDeleteGroupID = group.id
                } else {
                    deleteGroup(group.id)
                }
            }
        }
    }

    /// Asks before a group with something in it is deleted. Inline, not an alert: a sheet or
    /// alert on the popover's window misbehaves when the main window takes the click.
    private func deleteConfirmation(_ group: OverrideGroup, depth: Int) -> some View {
        HStack(spacing: LemonadeTheme.spaces.spacing200) {
            LemonadeUi.Text("Delete “\(group.name.isEmpty ? "Untitled group" : group.name)” and everything in it?",
                            textStyle: LemonadeTypography.shared.bodyXSmallRegular,
                            color: LemonadeTheme.colors.content.contentCritical, maxLines: 2)
                .frame(maxWidth: .infinity, alignment: .leading)
            LemonadeUi.Button(label: "Cancel", onClick: { pendingDeleteGroupID = nil },
                              variant: .neutral, type: .subtle, size: .small)
            LemonadeUi.Button(label: "Delete", onClick: { deleteGroup(group.id) },
                              variant: .critical, type: .subtle, size: .small)
        }
        .padding(.leading, LemonadeTheme.spaces.spacing300 + OverrideRuleRow.indent(depth))
        .padding(.trailing, LemonadeTheme.spaces.spacing300)
        .padding(.bottom, LemonadeTheme.spaces.spacing200)
    }

    private func deleteGroup(_ id: UUID) {
        pendingDeleteGroupID = nil
        withAnimation(.easeInOut(duration: 0.28)) {
            overrides.expandedGroups.subtract(OverrideGrouping.descendants(of: id, in: overrides.groups).union([id]))
            overrides.removeGroup(id)
        }
    }

    /// Moves a group into another group, or to the top level. Leaves out the group itself and
    /// the groups inside it.
    @ViewBuilder
    private func groupParentMenu(_ group: OverrideGroup, choices: [OverrideGroupChoice]) -> some View {
        let targets = choices.filter {
            OverrideGrouping.canMove(group.id, into: $0.id, groups: overrides.groups)
        }
        if !targets.isEmpty || group.parentID != nil {
            Menu("Move to group") {
                ForEach(targets) { target in
                    Button(target.title) { moveGroup(group.id, to: target.id) }
                        .disabled(target.id == group.parentID)
                }
                if group.parentID != nil {
                    if !targets.isEmpty { Divider() }
                    Button("Top level") { moveGroup(group.id, to: nil) }
                }
            }
        }
    }

    private func groupIcons(expanded: Bool) -> some View {
        HStack(spacing: 6) {
            Image(systemName: "chevron.right")
                .font(.system(size: 9, weight: .semibold))
                .foregroundStyle(LemonadeTheme.colors.content.contentTertiary)
                .rotationEffect(.degrees(expanded ? 90 : 0))
                .frame(width: 10)
            Image(systemName: expanded ? "folder.fill" : "folder")
                .font(.system(size: 11))
                .foregroundStyle(LemonadeTheme.colors.content.contentSecondary)
        }
    }

    private func emptyGroupRow(depth: Int) -> some View {
        LemonadeUi.Text("No overrides yet. Right-click an override and choose Move to group.",
                        textStyle: LemonadeTypography.shared.bodyXSmallRegular,
                        color: LemonadeTheme.colors.content.contentTertiary, maxLines: 2)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.leading, LemonadeTheme.spaces.spacing300 + OverrideRuleRow.indent(depth))
            .padding(.trailing, LemonadeTheme.spaces.spacing300)
            .padding(.vertical, LemonadeTheme.spaces.spacing200)
    }

    private func toggleExpanded(_ id: UUID) {
        if overrides.expandedGroups.contains(id) {
            overrides.expandedGroups.remove(id)
        } else {
            overrides.expandedGroups.insert(id)
        }
    }

    /// Makes a group at the end of `parent`'s groups (nil: the top level), and opens its name
    /// for typing.
    private func newGroup(in parent: UUID? = nil) {
        let group = OverrideGroup(name: "Untitled group", parentID: parent)
        withAnimation(.easeInOut(duration: 0.2)) {
            reveal(parent)
            overrides.expandedGroups.insert(group.id)
            overrides.saveGroup(group)
        }
        startRename(group)
    }

    private func moveRule(_ id: UUID, to groupID: UUID?) {
        withAnimation(.easeInOut(duration: 0.2)) {
            reveal(groupID)
            overrides.setGroup(groupID, for: id)
        }
    }

    private func moveGroup(_ id: UUID, to parent: UUID?) {
        withAnimation(.easeInOut(duration: 0.2)) {
            reveal(parent)
            overrides.setGroupParent(parent, for: id)
        }
    }

    /// Opens a group and every group above it, so what moves into it stays in sight.
    private func reveal(_ id: UUID?) {
        guard let id else { return }
        overrides.expandedGroups.insert(id)
        overrides.expandedGroups.formUnion(OverrideGrouping.ancestors(of: id, in: overrides.groups).map(\.id))
    }

    // MARK: - Drag and drop

    /// The id of the row a drag is over, which the list highlights.
    @State private var dropTarget: String?

    /// The group whose inline delete confirmation is showing.
    @State private var pendingDeleteGroupID: UUID?

    private func setDropTarget(_ target: String, _ targeted: Bool) {
        if targeted {
            dropTarget = target
        } else if dropTarget == target {
            dropTarget = nil
        }
    }

    /// Moves each dragged rule or group into `parent` (nil: the top level). Text that names no
    /// rule or group, a drop where the item already is, and a group dropped into itself or a
    /// group inside it, change nothing.
    private func drop(_ items: [String], into parent: UUID?) -> Bool {
        dropTarget = nil
        var moved = false
        for item in items.compactMap(OverrideDragItem.init(text:)) {
            switch item {
            case .rule(let id):
                guard let rule = overrides.rules.first(where: { $0.id == id }), rule.groupID != parent else { continue }
                moveRule(id, to: parent)
                moved = true
            case .group(let id):
                guard let group = overrides.groups.first(where: { $0.id == id }), group.parentID != parent,
                      OverrideGrouping.canMove(id, into: parent, groups: overrides.groups) else { continue }
                moveGroup(id, to: parent)
                moved = true
            }
        }
        return moved
    }

    private func dropHighlight(_ on: Bool) -> some View {
        RoundedRectangle(cornerRadius: 4)
            .fill(LemonadeTheme.colors.background.bgBrandSubtle)
            .opacity(on ? 1 : 0)
    }

    private func dragPreview(_ title: String, systemImage: String) -> some View {
        Label(title, systemImage: systemImage)
            .font(.system(size: 12, weight: .medium))
            .foregroundStyle(LemonadeTheme.colors.content.contentPrimary)
            .padding(.horizontal, LemonadeTheme.spaces.spacing200)
            .padding(.vertical, LemonadeTheme.spaces.spacing100)
            .background(LemonadeTheme.colors.background.bgDefault, in: RoundedRectangle(cornerRadius: 6))
    }

    private func startRename(_ group: OverrideGroup) {
        groupName = group.name
        renamingGroupID = group.id
        // After the field is in the view.
        DispatchQueue.main.async { groupNameFocused = true }
    }

    /// Saves the typed name. A blank name keeps the old one.
    private func commitRename() {
        guard renamingGroupID != nil else { return }
        defer { renamingGroupID = nil }
        let name = groupName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let id = renamingGroupID, !name.isEmpty,
              var group = overrides.groups.first(where: { $0.id == id }), group.name != name else { return }
        group.name = name
        overrides.saveGroup(group)
    }

    // MARK: - Empty state

    private var emptyState: some View {
        VStack(spacing: LemonadeTheme.spaces.spacing200) {
            Image(systemName: "bolt")
                .font(.system(size: 22, weight: .regular))
                .foregroundStyle(LemonadeTheme.colors.content.contentTertiary)
            LemonadeUi.Text("No response overrides",
                            textStyle: LemonadeTypography.shared.bodySmallMedium,
                            color: LemonadeTheme.colors.content.contentPrimary)
            LemonadeUi.Text("Right-click any captured request to override its response, or create one from scratch.",
                            textStyle: LemonadeTypography.shared.bodyXSmallRegular,
                            textAlign: .center,
                            color: LemonadeTheme.colors.content.contentSecondary)
            LemonadeUi.Text("Overrides replace the response your app receives.",
                            textStyle: LemonadeTypography.shared.bodyXSmallRegular,
                            textAlign: .center,
                            color: LemonadeTheme.colors.content.contentTertiary)
        }
        .frame(maxWidth: .infinity)
        .padding(.horizontal, LemonadeTheme.spaces.spacing400)
        .padding(.vertical, LemonadeTheme.spaces.spacing500)
    }

    // MARK: - Footer

    private var footer: some View {
        VStack(alignment: .leading, spacing: LemonadeTheme.spaces.spacing200) {
            HStack(spacing: LemonadeTheme.spaces.spacing200) {
                LemonadeUi.Button(label: "New override",
                                  onClick: { onEdit(.new(OverrideEditorSheet.blankRule(seedHost: seedHost))) },
                                  leadingIcon: .plus, variant: .neutral, type: .subtle, size: .small)
                LemonadeUi.Button(label: "New group", onClick: { newGroup() },
                                  leadingIcon: .plus, variant: .neutral, type: .subtle, size: .small)
            }

            // The visible teardown + blast-radius contract: exactly what is running, and where.
            statusLine
                .animation(.easeInOut(duration: 0.2), value: armingState)

            deviceNetworkSection

            HStack(spacing: LemonadeTheme.spaces.spacing200) {
                Button("Show log") {
                    NSWorkspace.shared.activateFileViewerSelecting([JacaLog.fileURL])
                }
                .buttonStyle(.link)
                .font(.system(size: 10))
                .help("Opens ~/.jaca/logs/jaca.log — what Jaca did, and why a rule did or didn't fire")

                if let last = overrides.lastActivity {
                    Text(last)
                        .font(LogLevelStyle.mono(9))
                        .foregroundStyle(LemonadeTheme.colors.content.contentTertiary)
                        .lineLimit(1).truncationMode(.head)
                        .help(last)
                }
            }
            .animation(.easeInOut(duration: 0.2), value: overrides.lastActivity)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, LemonadeTheme.spaces.spacing300)
        .padding(.vertical, LemonadeTheme.spaces.spacing200)
    }

    @ViewBuilder
    private var statusLine: some View {
        switch armingState {
        case .active(let port, let hosts):
            let hostText = hosts.isEmpty
                ? "No hosts routed"
                : "Diverting \(hosts.count) host\(hosts.count == 1 ? "" : "s"): \(hosts.sorted().joined(separator: ", "))"
            // Both halves are transport-dependent: only Android reaches this port through
            // `adb reverse`, and only Android has a tunnel to promise the removal of.
            LemonadeUi.Text("\(hostText) · \(transport.portLabel(port: port))",
                            textStyle: LemonadeTypography.shared.bodyXSmallRegular,
                            color: LemonadeTheme.colors.content.contentTertiary, maxLines: 4)
                .help(transport.routingScopeHelp)
        case .failed(let detail):
            VStack(alignment: .leading, spacing: 2) {
                LemonadeUi.Text("Overrides inactive",
                                textStyle: LemonadeTypography.shared.bodyXSmallMedium,
                                color: LemonadeTheme.colors.content.contentCritical)
                Text(detail)
                    .font(LogLevelStyle.mono(10))
                    .foregroundStyle(LemonadeTheme.colors.content.contentSecondary)
                    .textSelection(.enabled)      // it's a dev tool: let them copy the raw error
                    .lineLimit(3)
            }
        // Same sentence as the row badge and toolbar — one state, one wording.
        case .waitingForAgent, .agentTooOld, .waitingForApp, .detached:
            LemonadeUi.Text(armingState.blockedMessage ?? "",
                            textStyle: LemonadeTypography.shared.bodyXSmallRegular,
                            color: LemonadeTheme.colors.content.contentCaution, maxLines: 2)
        case .idle:
            LemonadeUi.Text(idleMessage,
                            textStyle: LemonadeTypography.shared.bodyXSmallRegular,
                            color: LemonadeTheme.colors.content.contentTertiary, maxLines: 2)
        }
    }

    private var idleMessage: String {
        Self.idleMessage(captureMode: session.captureMode, hasRules: !overrides.rules.isEmpty)
    }

    /// The idle line. Overrides run in both inspection modes, so only the companion stream,
    /// which applies no rule, gets the agent-only line.
    static func idleMessage(captureMode: CaptureMode, hasRules: Bool) -> String {
        if captureMode == .companion {
            return "Overrides apply to in-process agent capture. Other transports will follow."
        }
        return hasRules ? "Start capture to apply these overrides." : ""
    }

    /// Recovery for a device left behind by a crashed capture session. Clearing `http_proxy`
    /// isn't enough — Android also keeps `global_http_proxy_*` per network, and while those
    /// survive the device sits unvalidated ("connected, no internet").
    @ViewBuilder
    private var deviceNetworkSection: some View {
        if session.isADBDevice {
            Divider().overlay(LemonadeTheme.colors.border.borderNeutralLow)
            HStack(spacing: LemonadeTheme.spaces.spacing200) {
                VStack(alignment: .leading, spacing: 1) {
                    LemonadeUi.Text("Device proxy",
                                    textStyle: LemonadeTypography.shared.bodyXSmallMedium,
                                    color: LemonadeTheme.colors.content.contentSecondary)
                    LemonadeUi.Text(session.deviceProxyLingers
                                    ? "A proxy is still set on this device — it may have no internet."
                                    : "Not set.",
                                    textStyle: LemonadeTypography.shared.bodyXSmallRegular,
                                    color: session.deviceProxyLingers
                                        ? LemonadeTheme.colors.content.contentCaution
                                        : LemonadeTheme.colors.content.contentTertiary,
                                    maxLines: 2)
                }
                // The text takes the width; a Lemonade button fills whatever it's offered, so
                // beside a Spacer it took half the row and cut the warning off mid-sentence.
                .frame(maxWidth: .infinity, alignment: .leading)
                LemonadeUi.Button(
                    label: session.isRevertingDeviceProxy ? "Reverting…" : "Revert",
                    onClick: { Task { await session.revertDeviceProxy() } },
                    variant: .neutral, type: .subtle, size: .small,
                    enabled: !session.isRevertingDeviceProxy)
                .fixedSize()
                .help("Clears every proxy setting on this device and re-validates its network.")
            }
            // No horizontal padding: the footer already insets it, level with the rest of the footer.
            .padding(.vertical, LemonadeTheme.spaces.spacing200)
            .animation(.easeInOut(duration: 0.2), value: session.deviceProxyLingers)
            .animation(.easeInOut(duration: 0.2), value: session.isRevertingDeviceProxy)
        }
    }

    /// One reader for the arming state — see `NetworkSession.armingState`.
    private var armingState: InterceptArmingState { session.armingState }

    /// The interception point this tab captures through; keys every transport-dependent
    /// sentence here.
    private var transport: InterceptTransportID { session.interceptTransport }

    /// Seeds a from-scratch rule with the host the user is already looking at.
    private var seedHost: String? {
        session.selectedTransaction?.host ?? session.transactions.last?.host
    }

    /// Why this rule can't run on the tab's current transport, using the same clamp as runtime.
    private func blockedReason(for rule: OverrideRule, active: Bool) -> String? {
        guard active, overrides.masterEnabled else { return nil }
        // Nothing is running, so there is no transport to be incompatible with.
        guard session.hasRunningSource else { return nil }
        let compiled = CompiledRule(rule: rule, program: nil, regex: nil)
        let (_, skip) = OverrideMatching.decide(compiled,
                                                transport: session.interceptTransport,
                                                capabilities: session.activeInterceptCapabilities,
                                                masterEnabled: true)
        return skip?.message
    }
}

// MARK: - Row

/// One rule. **No whole-row tap gesture**: the name/pattern block is its own button and the
/// switch is a sibling, because a row-level `onTapGesture` fights the switch for the click.
private struct OverrideRuleRow: View {
    /// How far a row sits in for its depth. The indent stops growing after a few levels, so a
    /// deep tree still fits in the popover.
    static func indent(_ depth: Int) -> CGFloat { CGFloat(min(max(depth, 0), 4)) * 16 }

    let rule: OverrideRule
    /// On, and so are its group and every group above it.
    let active: Bool
    /// 0 for a rule in no group, 1 for a rule in a top-level group.
    let depth: Int
    let hitCount: Int
    let diagnostic: String?
    let blockedReason: String?
    let masterEnabled: Bool
    let groupChoices: [OverrideGroupChoice]
    let onToggle: (Bool) -> Void
    let onEdit: () -> Void
    let onMoveUp: (() -> Void)?
    let onMoveDown: (() -> Void)?
    /// nil takes the rule out of its group.
    let onMoveToGroup: (UUID?) -> Void
    let onDuplicate: () -> Void
    let onDelete: () -> Void

    private var patternText: some View {
        Text(rule.matcher.pattern.isEmpty ? "No pattern" : rule.matcher.pattern)
            .font(LogLevelStyle.mono(10))
            .foregroundStyle(LemonadeTheme.colors.content.contentTertiary)
            .lineLimit(1)
            .truncationMode(.middle)
    }

    var body: some View {
        HStack(spacing: LemonadeTheme.spaces.spacing200) {
            Button(action: onEdit) {
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 5) {
                        Text(rule.displayName)
                            .font(.system(size: 12, weight: .medium))
                            .foregroundStyle(LemonadeTheme.colors.content.contentPrimary)
                            .lineLimit(1)
                        if diagnostic != nil {
                            Image(systemName: "exclamationmark.circle.fill")
                                .font(.system(size: 9))
                                .foregroundStyle(LemonadeTheme.colors.content.contentCaution)
                        }
                    }
                    // The full pattern on hover, unless a diagnostic owns the tooltip: an inner
                    // help would win and hide it.
                    if diagnostic == nil, !rule.matcher.pattern.isEmpty {
                        patternText.help(rule.matcher.pattern)
                    } else {
                        patternText
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(diagnostic ?? "Edit this override")

            if let blockedReason {
                LemonadeUi.Tag(label: "not here", voice: .warning)
                    .help(blockedReason)
            } else if hitCount > 0 {
                Text("\(hitCount)×")
                    .font(.system(size: 10, weight: .medium))
                    .foregroundStyle(LemonadeTheme.colors.content.contentSecondary)
                    .contentTransition(.numericText())
                    .help("Applied \(hitCount) time\(hitCount == 1 ? "" : "s") this session")
            }

            LemonadeUi.Switch(checked: rule.enabled, onCheckedChange: onToggle, enabled: masterEnabled)
        }
        .padding(.leading, LemonadeTheme.spaces.spacing300 + Self.indent(depth))
        .padding(.trailing, LemonadeTheme.spaces.spacing300)
        .padding(.vertical, LemonadeTheme.spaces.spacing200)
        .opacity(active && masterEnabled ? 1 : 0.45)
        .animation(.easeInOut(duration: 0.2), value: active)
        .animation(.easeInOut(duration: 0.2), value: masterEnabled)
        .contextMenu {
            Button("Edit override…", action: onEdit)
            if let onMoveUp { Button("Move up", action: onMoveUp) }
            if let onMoveDown { Button("Move down", action: onMoveDown) }
            if !groupChoices.isEmpty {
                Menu("Move to group") {
                    ForEach(groupChoices) { choice in
                        Button(choice.title) { onMoveToGroup(choice.id) }
                            .disabled(choice.id == rule.groupID)
                    }
                    if depth > 0 {
                        Divider()
                        Button("No group") { onMoveToGroup(nil) }
                    }
                }
            }
            Divider()
            Button("Duplicate", action: onDuplicate)
            Button("Delete", role: .destructive, action: onDelete)
        }
    }
}

// MARK: - Visible rows

/// One line of the list: a group, a rule, or the note in an open group with nothing in it.
private enum OverrideListRow: Identifiable {
    /// `position` is the group's place among the groups with its parent, of `siblings`.
    case group(OverrideGrouping.Node, depth: Int, position: Int, siblings: Int)
    /// `position` is the rule's place among its group's own rules, of `count`.
    case rule(OverrideRule, depth: Int, position: Int, count: Int)
    case empty(UUID, depth: Int)

    var id: String {
        switch self {
        case .group(let node, _, _, _): "group-\(node.id)"
        case .rule(let rule, _, _, _): "rule-\(rule.id)"
        case .empty(let id, _): "empty-\(id)"
        }
    }

    /// Where a drop on this row puts the item: into the group for a group row or an empty
    /// group's note, into the rule's own group for a rule row, and nil (the top level) for a
    /// rule in no group.
    var dropParent: UUID? {
        switch self {
        case .group(let node, _, _, _): node.id
        case .rule(let rule, let depth, _, _): depth == 0 ? nil : rule.groupID
        case .empty(let id, _): id
        }
    }

    /// The rows the list shows: each group, and when it is open, the groups inside it and then
    /// its own rules, one level further in. The rules in no group come last.
    static func rows(_ tree: OverrideGrouping.Tree, expanded: Set<UUID>) -> [OverrideListRow] {
        var result: [OverrideListRow] = []
        func add(_ nodes: [OverrideGrouping.Node], depth: Int) {
            for (position, node) in nodes.enumerated() {
                result.append(.group(node, depth: depth, position: position, siblings: nodes.count))
                guard expanded.contains(node.id) else { continue }
                if node.children.isEmpty && node.rules.isEmpty {
                    result.append(.empty(node.id, depth: depth + 1))
                }
                add(node.children, depth: depth + 1)
                for (index, rule) in node.rules.enumerated() {
                    result.append(.rule(rule, depth: depth + 1, position: index, count: node.rules.count))
                }
            }
        }
        add(tree.nodes, depth: 0)
        for (index, rule) in tree.loose.enumerated() {
            result.append(.rule(rule, depth: 0, position: index, count: tree.loose.count))
        }
        return result
    }
}

/// A group in a Move to group menu: its id, and its path as the title.
private struct OverrideGroupChoice: Identifiable {
    let id: UUID
    let title: String
}

/// What a row puts on the pasteboard when it is dragged: plain text that names a rule or a group.
private enum OverrideDragItem {
    case rule(UUID)
    case group(UUID)

    private static let rulePrefix = "jaca-override-rule:"
    private static let groupPrefix = "jaca-override-group:"

    var text: String {
        switch self {
        case .rule(let id): Self.rulePrefix + id.uuidString
        case .group(let id): Self.groupPrefix + id.uuidString
        }
    }

    /// Nil for text that names no rule or group, such as text dragged in from another app.
    init?(text: String) {
        if text.hasPrefix(Self.rulePrefix), let id = UUID(uuidString: String(text.dropFirst(Self.rulePrefix.count))) {
            self = .rule(id)
        } else if text.hasPrefix(Self.groupPrefix),
                  let id = UUID(uuidString: String(text.dropFirst(Self.groupPrefix.count))) {
            self = .group(id)
        } else {
            return nil
        }
    }
}
