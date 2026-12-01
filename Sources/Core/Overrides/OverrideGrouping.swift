import Foundation

/// How groups order and gate the rule list. Groups nest through `OverrideGroup.parentID`, like
/// directories. The rule list is kept in display order, which is also precedence: a depth-first
/// walk where, in each group, the rules of its child groups come first and its own rules last.
/// The rules in no group come after every group. A rule whose `groupID` names no group counts as
/// in no group, and a group whose parent is unknown, or whose parents make a loop, counts as at
/// the top level.
enum OverrideGrouping {

    /// One group in the tree, with its own rules and the groups inside it.
    struct Node: Equatable, Identifiable {
        var group: OverrideGroup
        var children: [Node]
        var rules: [OverrideRule]
        var id: UUID { group.id }

        /// This group's rules and the rules of every group inside it.
        var ruleCount: Int { rules.count + children.reduce(0) { $0 + $1.ruleCount } }
    }

    /// The groups as a tree, and the rules in no group.
    struct Tree: Equatable {
        var nodes: [Node]
        var loose: [OverrideRule]
    }

    /// One group and its own rules, or (`group` nil) the rules in no group. `depth` is 0 for a
    /// top-level group.
    struct Section: Equatable {
        var group: OverrideGroup?
        var depth = 0
        var rules: [OverrideRule]
    }

    // MARK: - Groups

    /// The groups with every bad parent set to nil: a parent no group has, or one that makes a
    /// loop (the loop is broken at its first group in list order). The order is unchanged.
    static func repaired(_ groups: [OverrideGroup]) -> [OverrideGroup] {
        var result = groups
        var index: [UUID: Int] = [:]
        for (i, group) in result.enumerated() where index[group.id] == nil { index[group.id] = i }
        for i in result.indices {
            var seen: Set<UUID> = [result[i].id]
            var parent = result[i].parentID
            while let id = parent {
                guard let at = index[id], !seen.contains(id) else {
                    result[i].parentID = nil
                    break
                }
                seen.insert(id)
                parent = result[at].parentID
            }
        }
        return result
    }

    /// The groups repaired and in display order: each group, then the groups inside it, with
    /// sibling groups in the order they had. A group listed twice is kept once.
    static func normalizedGroups(_ groups: [OverrideGroup]) -> [OverrideGroup] {
        var unique: [OverrideGroup] = []
        var ids: Set<UUID> = []
        for group in groups where ids.insert(group.id).inserted { unique.append(group) }
        let fixed = repaired(unique)
        let byParent = Dictionary(grouping: fixed, by: \.parentID)
        var result: [OverrideGroup] = []
        // A stack, not recursion: the depth has no limit.
        var stack = Array((byParent[nil] ?? []).reversed())
        while let group = stack.popLast() {
            result.append(group)
            stack.append(contentsOf: (byParent[group.id] ?? []).reversed())
        }
        return result
    }

    /// The group with this id, or nil.
    static func group(_ id: UUID?, in groups: [OverrideGroup]) -> OverrideGroup? {
        guard let id else { return nil }
        return groups.first { $0.id == id }
    }

    /// The groups above this one, nearest first. Stops at an unknown parent or a loop.
    static func ancestors(of id: UUID, in groups: [OverrideGroup]) -> [OverrideGroup] {
        let byID = lookup(groups)
        var result: [OverrideGroup] = []
        var seen: Set<UUID> = [id]
        var parent = byID[id]?.parentID
        while let next = parent, seen.insert(next).inserted, let group = byID[next] {
            result.append(group)
            parent = group.parentID
        }
        return result
    }

    /// The ids of every group inside this one, at any depth (not the group itself).
    static func descendants(of id: UUID, in groups: [OverrideGroup]) -> Set<UUID> {
        let byParent = Dictionary(grouping: repaired(groups), by: \.parentID)
        var result: Set<UUID> = []
        var stack = [id]
        while let next = stack.popLast() {
            for child in byParent[next] ?? [] where result.insert(child.id).inserted {
                stack.append(child.id)
            }
        }
        result.remove(id)
        return result
    }

    /// How deep the group is: 0 at the top level.
    static func depth(of id: UUID, in groups: [OverrideGroup]) -> Int {
        ancestors(of: id, in: groups).count
    }

    /// The names from the top-level group down to this one, joined with " / ".
    static func path(of id: UUID, in groups: [OverrideGroup], untitled: String = "Untitled group") -> String {
        guard let group = group(id, in: groups) else { return "" }
        return ([group] + ancestors(of: id, in: groups)).reversed()
            .map { $0.name.isEmpty ? untitled : $0.name }
            .joined(separator: " / ")
    }

    /// Whether a group can go into `parent` (nil: the top level): not into itself, nor into a
    /// group inside it.
    static func canMove(_ id: UUID, into parent: UUID?, groups: [OverrideGroup]) -> Bool {
        guard let parent else { return true }
        guard parent != id, group(parent, in: groups) != nil else { return false }
        return !descendants(of: id, in: groups).contains(parent)
    }

    // MARK: - Rules

    /// The groups as a tree, each group with its own rules in the relative order they had.
    static func tree(_ rules: [OverrideRule], groups: [OverrideGroup]) -> Tree {
        let ordered = normalizedGroups(groups)
        let known = Set(ordered.map(\.id))
        var byGroup: [UUID: [OverrideRule]] = [:]
        var loose: [OverrideRule] = []
        for rule in rules {
            if let id = rule.groupID, known.contains(id) {
                byGroup[id, default: []].append(rule)
            } else {
                loose.append(rule)
            }
        }
        let byParent = Dictionary(grouping: ordered, by: \.parentID)
        // Built bottom-up from the display order reversed, so a child is done before its parent.
        var built: [UUID: Node] = [:]
        for group in ordered.reversed() {
            let children = (byParent[group.id] ?? []).compactMap { built.removeValue(forKey: $0.id) }
            built[group.id] = Node(group: group, children: children, rules: byGroup[group.id] ?? [])
        }
        let nodes = (byParent[nil] ?? []).compactMap { built[$0.id] }
        return Tree(nodes: nodes, loose: loose)
    }

    /// Every group (also an empty one) in display order with its own rules, then the rules in no
    /// group. That last section is left out when it is empty.
    static func sections(_ rules: [OverrideRule], groups: [OverrideGroup]) -> [Section] {
        let tree = tree(rules, groups: groups)
        var result: [Section] = []
        var stack = tree.nodes.reversed().map { ($0, 0) }
        while let (node, depth) = stack.popLast() {
            result.append(Section(group: node.group, depth: depth, rules: node.rules))
            stack.append(contentsOf: node.children.reversed().map { ($0, depth + 1) })
        }
        if !tree.loose.isEmpty { result.append(Section(group: nil, rules: tree.loose)) }
        return result
    }

    /// The rules in precedence order: in each group, the rules of the groups inside it first,
    /// then its own rules; the rules in no group last.
    static func normalized(_ rules: [OverrideRule], groups: [OverrideGroup]) -> [OverrideRule] {
        let tree = tree(rules, groups: groups)
        var result: [OverrideRule] = []
        // Post-order without recursion: a node is visited once to push its children, and once
        // more (marked done) to add its own rules after theirs.
        var stack = tree.nodes.reversed().map { ($0, false) }
        while let (node, done) = stack.popLast() {
            if done {
                result.append(contentsOf: node.rules)
            } else {
                stack.append((node, true))
                stack.append(contentsOf: node.children.reversed().map { ($0, false) })
            }
        }
        return result + tree.loose
    }

    /// The group a rule is in, or nil when it is in none (or its group is gone).
    static func group(of rule: OverrideRule, in groups: [OverrideGroup]) -> OverrideGroup? {
        group(rule.groupID, in: groups)
    }

    /// The ids of the groups whose rules can apply: the group is on, and so is every group
    /// above it.
    static func activeGroupIDs(_ groups: [OverrideGroup]) -> Set<UUID> {
        var result: Set<UUID> = []
        // Display order puts a parent before its children.
        for group in normalizedGroups(groups) where group.enabled {
            if group.parentID.map({ result.contains($0) }) ?? true { result.insert(group.id) }
        }
        return result
    }

    /// Whether the rule applies, master switch aside: it is on, and so is its group and every
    /// group above it.
    static func isActive(_ rule: OverrideRule, groups: [OverrideGroup]) -> Bool {
        isActive(rule, groups: groups, activeGroups: activeGroupIDs(groups))
    }

    /// `isActive` with `activeGroupIDs` worked out once, for a whole list.
    static func isActive(_ rule: OverrideRule, groups: [OverrideGroup], activeGroups: Set<UUID>) -> Bool {
        guard rule.enabled else { return false }
        guard let id = rule.groupID, group(id, in: groups) != nil else { return true }
        return activeGroups.contains(id)
    }

    /// The index to swap the rule at `index` with, to move it by `offset` among its group's own
    /// rules, or nil when that would cross into another group or off the list.
    static func moveTarget(in rules: [OverrideRule], groups: [OverrideGroup], index: Int, offset: Int) -> Int? {
        guard rules.indices.contains(index) else { return nil }
        // `offset` can come off the wire: no overflow trap.
        let (target, overflow) = index.addingReportingOverflow(offset)
        guard !overflow, rules.indices.contains(target) else { return nil }
        let section = group(of: rules[index], in: groups)?.id
        guard group(of: rules[target], in: groups)?.id == section else { return nil }
        return target
    }

    private static func lookup(_ groups: [OverrideGroup]) -> [UUID: OverrideGroup] {
        var byID: [UUID: OverrideGroup] = [:]
        for group in groups where byID[group.id] == nil { byID[group.id] = group }
        return byID
    }
}
