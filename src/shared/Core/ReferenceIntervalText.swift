import Foundation

/// Display-only reference bounds; classification and unit conversion remain server-owned.
public nonisolated enum ReferenceIntervalText {
    public static func compact(_ rule: JSONValue, unit: String, divisor: Double) -> String {
        let lower = rule["lower"].numberValue.map { ($0 / divisor).formatted(.number.precision(.significantDigits(1...15))) }
        let upper = rule["upper"].numberValue.map { ($0 / divisor).formatted(.number.precision(.significantDigits(1...15))) }
        let openLow = rule["lower_inclusive"] == .bool(false)
        let openHigh = rule["upper_inclusive"] == .bool(false)
        let bounds: String
        switch (lower, upper) {
        case let (l?, u?): bounds = (openLow ? ">" : "") + l + "–" + (openHigh ? "<" : "") + u
        case let (l?, nil): bounds = (openLow ? "> " : "≥ ") + l
        case let (nil, u?): bounds = (openHigh ? "< " : "≤ ") + u
        default: return "—"
        }
        return unit.isEmpty ? bounds : bounds + " " + unit
    }

    public static func interval(_ rule: JSONValue, unit: String, sleepDuration: Bool) -> String {
        func bound(_ value: JSONValue) -> String {
            guard let number = value.numberValue else { return "—" }
            return sleepDuration ? MetricPresentation.duration(number) : number.formatted(.number.precision(.fractionLength(0...3)))
        }
        let suffix = sleepDuration || unit.isEmpty ? "" : " " + HistoricalValue.displayUnit(unit, kind: "")
        if rule["lower"] == .null { return "\(rule["upper_inclusive"] == .bool(false) ? "<" : "≤") \(bound(rule["upper"]))\(suffix)" }
        if rule["upper"] == .null { return "\(rule["lower_inclusive"] == .bool(false) ? ">" : "≥") \(bound(rule["lower"]))\(suffix)" }
        return "\(bound(rule["lower"])) \(rule["lower_inclusive"] == .bool(false) ? "<" : "≤") value \(rule["upper_inclusive"] == .bool(false) ? "<" : "≤") \(bound(rule["upper"]))\(suffix)"
    }
}
