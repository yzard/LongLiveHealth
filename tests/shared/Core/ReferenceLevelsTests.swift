import Testing
@testable import LongLiveHealthCore

@Test func referenceLevelsCountDaysNotSourcesAndSeparateEqualStatusBands() {
    let bands: [JSONValue] = [
        .object(["status": .string("high"), "label": .string("Overweight"), "lower": .number(25), "upper": .number(30)]),
        .object(["status": .string("high"), "label": .string("Obesity class 1"), "lower": .number(30), "upper": .number(35)])
    ]
    let rule: JSONValue = .object(["id": .string("adult"), "bands": .array(bands)])
    func day(_ source: String, _ start: Double, _ label: String) -> JSONValue {
        .object(["source": .string(source), "start_at": .number(start), "last_at": .number(start + 100), "unit": .string("count"), "reference_assessment": .object(["status": .string("high"), "label": .string(label), "applicable_rule": rule])])
    }
    let days = [day("watch", 0, "Overweight"), day("phone", 0, "Obesity class 1"), day("watch", 86400, "Obesity class 1")]
    let levels = ReferenceLevels.levels(days: days, names: ["watch": "Apple Watch", "phone": "iPhone"])
    #expect(levels.count == 2)
    #expect(levels.allSatisfy { $0["days"] == .number(1) })
    #expect(ReferenceLevels.levels(days: [], names: [:]).isEmpty)
}

@Test func changingHeightKeepsDistinctWeightBands() {
    func day(_ start: Double, _ upper: Double) -> JSONValue {
        .object(["source": .string("scale"), "start_at": .number(start), "last_at": .number(start + 1), "unit": .string("kg"), "reference_assessment": .object(["label": .string("In range"), "status": .string("in_range"), "applicable_rule": .object(["id": .string("weight"), "lower": .number(50), "upper": .number(upper), "bands": .array([])])])])
    }
    let result = ReferenceLevels.levels(days: [day(0, 70), day(86400, 80)], names: [:])
    let normal = result
    #expect(normal.count == 2)
    #expect(normal.allSatisfy { $0["days"] == .number(1) })
}

@Test func componentReferenceLevelsUseOnlyVisiblePeriodAndLatestTime() {
    let rows: [JSONValue] = [
        .object(["source":.string("watch"),"unit":.string("mmHg"),"last_at":.number(100),"reference_assessment":.object(["label":.string("old")])]),
        .object(["source":.string("watch"),"unit":.string("mmHg"),"last_at":.number(200),"reference_assessment":.object(["label":.string("latest")])]),
        .object(["source":.string("phone"),"unit":.string("mmHg"),"last_at":.number(250)]),
        .object(["source":.string("watch"),"unit":.string("kPa"),"last_at":.number(240)])
    ]
    let visible = ReferenceLevels.visibleDays(rows, start:150,end:250,unit:"mmHg",hiddenSources:["phone"])
    #expect(visible.count == 1)
    #expect(ReferenceLevels.latestAssessment(Array(rows.prefix(2).reversed()))["label"] == .string("latest"))
    #expect(ReferenceLevels.latestAssessment(visible)["label"] == .string("latest"))
}

@Test func referenceDurationUsesHoursWhileLaboratorySecondsRemainSeconds() {
    let sleep: JSONValue = .object(["lower":.number(25200),"upper":.number(34200)])
    #expect(ReferenceIntervalText.interval(sleep,unit:"s",sleepDuration:true) == "7 hr 0 min ≤ value ≤ 9 hr 30 min")
    #expect(ReferenceIntervalText.interval(sleep,unit:"seconds",sleepDuration:true) == "7 hr 0 min ≤ value ≤ 9 hr 30 min")
    let clotting: JSONValue = .object(["lower":.number(11),"upper":.number(13.5)])
    #expect(ReferenceIntervalText.interval(clotting,unit:"s",sleepDuration:false) == "11 ≤ value ≤ 13.5 s")
}

@Test func identicalReferenceBoundsMergeSourcesAndCountEachDayOnce() {
    func day(_ source: String, _ start: Double, general: Bool = false, inclusive: Bool = true) -> JSONValue {
        .object(["source": .string(source), "start_at": .number(start), "unit": .string("mg/dL"),
                 "reference_assessment": .object(["kind": .string(general ? "guide" : "report_reference"),
                    "status": .string("in_range"), "applicable_rule": .object(["id": .string(source),
                        "lower": .number(0.7), "upper": .number(1.3), "upper_inclusive": .bool(inclusive)])])])
    }
    let rows = ReferenceLevels.levels(days: [day("A", 0), day("B", 0), day("X", 86400, general: true), day("C", 0, inclusive: false)], names: [:])
    #expect(rows.count == 2)
    let merged = rows.first { $0["general"].boolValue }
    #expect(merged?["sources"] == .array([.string("A"), .string("B")]))
    #expect(merged?["in_range"] == .number(2))
    #expect(merged?["low"] == .number(0))
}

@Test func generalBandsStayTogetherBeforeSourceGroups() {
    func day(_ source: String, _ lower: Double, general: Bool = false) -> JSONValue {
        .object(["source": .string(source), "start_at": .number(0), "unit": .string("ng/mL"),
                 "reference_assessment": .object(["kind": .string(general ? "guide" : "report_reference"),
                    "applicable_rule": .object(["lower": .number(lower), "upper": .number(lower + 10)])])])
    }
    let input = [day("B", 15), day("A", 25), day("guideline", 50, general: true),
                 day("A", 10), day("guideline", 5, general: true), day("B", 50)]
    let rows = ReferenceLevels.levels(days: input, names: [:])
    #expect(rows.map { $0["lower"].numberValue } == [5, 50, 10, 25, 15])
    #expect(rows[1]["sources"] == .array([.string("B")]))
    #expect(ReferenceLevels.levels(days: Array(input.reversed()), names: [:]) == rows)
}
