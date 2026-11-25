import Foundation

/// Presentation counts only. Eligibility and medical classification come from the API.
public nonisolated enum ReferenceLevels {
    public static func visibleDays(_ days: [JSONValue], start: Double, end: Double, unit: String, hiddenSources: Set<String>) -> [JSONValue] {
        days.filter {
            !hiddenSources.contains($0["source"].stringValue) && $0["unit"].stringValue == unit &&
            ($0["last_at"].numberValue ?? -.infinity) >= start && ($0["last_at"].numberValue ?? .infinity) < end
        }
    }
    public static func latestAssessment(_ days: [JSONValue]) -> JSONValue {
        days.max { ($0["last_at"].numberValue ?? 0) < ($1["last_at"].numberValue ?? 0) }?["reference_assessment"] ?? .null
    }
    public static func levels(days: [JSONValue], names: [String: String]) -> [JSONValue] {
        struct Interval {
            var row: JSONValue
            var sources = Set<String>()
            var labels = Set<String>()
            var general = false
            var observations: [Double: (priority: Int, time: Double, source: String, status: String)] = [:]
        }
        var intervals: [String: Interval] = [:]
        for day in days {
            let assessment = day["reference_assessment"]
            let rule = assessment["applicable_rule"]
            guard let start = day["start_at"].numberValue, rule != .null else { continue }
            let bands = rule["bands"].arrayValue
            let matched = bands.first { $0["label"] == assessment["label"] }
            let source = day["source"].stringValue
            let sourceName = names[source] ?? assessment["reference_origin"]["name"].stringValue
            let priority = MetricPresentation.devicePriority(name: sourceName)
            let time = day["last_at"].numberValue ?? start
            for band in bands.isEmpty ? [rule] : bands {
                let lower = band["lower"].numberValue
                let upper = band["upper"].numberValue
                guard lower != nil || upper != nil else { continue }
                let key = [day["unit"].stringValue, lower.map { String($0) } ?? "", upper.map { String($0) } ?? "",
                           lower != nil && band["lower_inclusive"] == .bool(false) ? "open" : "closed",
                           upper != nil && band["upper_inclusive"] == .bool(false) ? "open" : "closed"].joined(separator: "|")
                var item = intervals[key] ?? Interval(row: band)
                if assessment["kind"] == .string("report_reference") {
                    item.sources.insert(sourceName.isEmpty ? source : sourceName)
                } else { item.general = true }
                if !bands.isEmpty { item.labels.insert(band["label"].stringValue) }
                item.row["id"] = .string(key)
                item.row["unit"] = day["unit"]
                item.row["start_at"] = .number(min(item.row["start_at"].numberValue ?? start, start))
                let end = day["end_at"].numberValue ?? start + 86400
                item.row["end_at"] = .number(max(item.row["end_at"].numberValue ?? end, end))
                var status = assessment["status"].stringValue
                if !bands.isEmpty {
                    if matched == band { status = "in_range" }
                    else if let bound = matched?["upper"].numberValue, let lower, bound <= lower { status = "low" }
                    else if let bound = matched?["lower"].numberValue, let upper, bound >= upper { status = "high" }
                    else { status = "" }
                }
                if ["low","in_range","high"].contains(status) {
                    let old = item.observations[start]
                    if old == nil || (priority, -time, source) < (old!.priority, -old!.time, old!.source) {
                        item.observations[start] = (priority, time, source, status)
                    }
                }
                intervals[key] = item
            }
        }
        return intervals.values.map { item in
            var row = item.row
            for status in ["low","in_range","high"] {
                row[status] = .number(Double(item.observations.values.filter { $0.status == status }.count))
            }
            row["days"] = row["in_range"]
            row["sources"] = .array(item.sources.sorted().map(JSONValue.string))
            row["labels"] = .array(item.labels.sorted().map(JSONValue.string))
            row["general"] = .bool(item.general)
            return row
        }.sorted {
            let leftGeneral = $0["general"].boolValue
            let rightGeneral = $1["general"].boolValue
            if leftGeneral != rightGeneral { return leftGeneral }
            if !leftGeneral {
                let lhs = $0["sources"].arrayValue.map(\.stringValue)
                let rhs = $1["sources"].arrayValue.map(\.stringValue)
                if lhs != rhs { return lhs.lexicographicallyPrecedes(rhs) }
            }
            let left = ($0["lower"].numberValue ?? -.infinity, $0["upper"].numberValue ?? .infinity, $0["id"].stringValue)
            let right = ($1["lower"].numberValue ?? -.infinity, $1["upper"].numberValue ?? .infinity, $1["id"].stringValue)
            return left < right
        }
    }
}
