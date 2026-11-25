import SwiftUI
#if canImport(Charts)
import Charts
#endif

/// Shared presentation of server-computed ranges. No raw-sample aggregation occurs here.
struct MetricChart: View {
    let model: AppModel
    let guidance: JSONValue
    let ranges: JSONValue
    let unit: String
    var metricKind: String = ""
    let divisor: Double
    let sourceKeys: [String]
    let names: [String: String]
    let initialPeriod: ChartPeriod
    let showsHour: Bool
    let heartRate: Bool
    let navigationTimestamps: [Double]?
    let onWindowChange: ((ChartWindow) -> Void)?
    var evidence: [JSONValue] = []
    @Environment(\.timeZone) var timeZone
    @State var emptyAnchor = Date().timeIntervalSince1970
    @State var window: ChartWindow?
    @State var selected: JSONValue?
    @State var selectedLevelID: String?
    @State var expandedRangeID: String?
    @State var referenceSelection: ReferenceGuideSelection?
    @State var hiddenSources: Set<String> = []
    @State var hiddenComponents: Set<String> = []
    private var components: [JSONValue] { ranges["components"].arrayValue }
    private func componentName(_ row: JSONValue) -> String {
        components.first { $0["id"] == row["component"] }?["title"].stringValue ?? ""
    }

    private var scaleLabels: [String] { ranges["scale_labels"].arrayValue.map(\.stringValue) }
    private var isBinary: Bool { ranges["result_kind"].stringValue == "binary" }
    private var selectedEvidence: [JSONValue] {
        guard let selected, let start = selected["start_at"].numberValue,
              let end = selected["end_at"].numberValue else { return [] }
        let source = selected["source"].stringValue
        let kind = ranges["result_kind"].stringValue
        return evidence.filter { record in
            guard SourceNames.key(record) == source, let at = record["timestamp"].numberValue,
                  at >= start, at < end else { return false }
            let shape = record["special_chart"]
            if kind.isEmpty { return shape == .null || shape["kind"].stringValue == "numeric" }
            guard shape["kind"].stringValue == kind else { return false }
            return !isBinary || Double(shape["lower"].stringValue) == selected["min"].numberValue
        }
    }

    private var calendar: Calendar {
        var value = Calendar(identifier: .gregorian)
        value.timeZone = timeZone
        value.firstWeekday = 1
        return value
    }
    private var timestamps: [Double] {
        if let navigationTimestamps { return navigationTimestamps.isEmpty ? [emptyAnchor] : navigationTimestamps }
        let archive = ranges[ChartPeriod.all.rawValue].arrayValue
        return (archive.isEmpty ? ranges["D"].arrayValue : archive)
            .filter { $0["unit"].stringValue == unit }.flatMap { [$0["first_at"].numberValue, $0["last_at"].numberValue].compactMap { $0 } }
    }
    private var active: ChartWindow { window ?? ChartWindow(timestamps: timestamps, period: initialPeriod, calendar: calendar) }
    private var rows: [JSONValue] {
        ranges[active.period.rawValue].arrayValue.filter {
            !hiddenSources.contains($0["source"].stringValue) && !hiddenComponents.contains($0["component"].stringValue) && $0["unit"].stringValue == unit && (active.period == .all || (($0["end_at"].numberValue ?? 0) > active.start && ($0["start_at"].numberValue ?? 0) < active.start + active.length))
        }
    }
    private var plotStart: Double {
        guard active.period == .all else { return active.start }
        let firstBucketStart = ranges[ChartPeriod.all.rawValue].arrayValue.compactMap { $0["start_at"].numberValue }.min()
        return min(active.start, firstBucketStart ?? active.start)
    }
    private var plotEnd: Double {
        guard active.period == .all else { return active.start + active.length }
        // Include the far edge of the final bucket, even for a one-point archive.
        let lastBucketEnd = ranges[ChartPeriod.all.rawValue].arrayValue.compactMap { $0["end_at"].numberValue }.max()
        return max(active.start + active.length, lastBucketEnd ?? active.start)
    }
    private var referenceLevels: [JSONValue] {
        if !components.isEmpty || !scaleLabels.isEmpty { return [] }
        let days = ranges["reference_days"].arrayValue.filter {
            !hiddenSources.contains($0["source"].stringValue) && !hiddenComponents.contains($0["component"].stringValue) && $0["unit"].stringValue == unit &&
            ($0["last_at"].numberValue ?? 0) >= plotStart && ($0["last_at"].numberValue ?? 0) < plotEnd
        }
        let deviceNames = Dictionary(uniqueKeysWithValues: sourceKeys.map { key in
            (key, model.sourceLabel(key, name: names[key] ?? key))
        })
        return ReferenceLevels.levels(days: days, names: deviceNames)
    }
    private var referenceBand: JSONValue {
        referenceLevels.first { $0["id"].stringValue == selectedLevelID } ??
        referenceLevels.filter { ($0["days"].numberValue ?? 0) > 0 }.max { ($0["days"].numberValue ?? 0) < ($1["days"].numberValue ?? 0) } ?? .null
    }
    @ViewBuilder private func intervalRows(_ levels: [JSONValue], component: String) -> some View {
        ForEach(levels, id: \.identifier) { level in
            let key = component + "|" + level.identifier
            let expanded = expandedRangeID == key
            let sources = level["sources"].arrayValue.map(\.stringValue) + (level["general"].boolValue ? [uiText("General reference")] : [])
            let labels = level["labels"].arrayValue.map { uiLabel($0.stringValue) }
            VStack(alignment: .leading, spacing: 6) {
                Button {
                    expandedRangeID = expanded ? nil : key
                    selectedLevelID = level.identifier
                } label: {
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text((sources + labels).joined(separator: " · "))
                            .frame(maxWidth: .infinity, alignment: .leading)
                        Text(ReferenceIntervalText.compact(level, unit: displayUnit, divisor: divisor))
                            .fixedSize(horizontal: true, vertical: false)
                        Image(systemName: expanded ? "chevron.up" : "chevron.down")
                    }
                    .font(.subheadline.weight(.regular))
                    .foregroundStyle(.primary)
                    #if !os(Android)
                    .contentShape(Rectangle())
                    #endif
                }.buttonStyle(.plain)
                if expanded {
                    ForEach(["low", "in_range", "high"], id: \.self) { status in
                        HStack {
                            Text(uiLabel(status == "low" ? "Below range" : status == "high" ? "Above range" : "In range"))
                            Spacer()
                            let count = Int(level[status].numberValue ?? 0)
                            Text(count == 1 ? uiText("1 day") : uiText("\(count) days"))
                        }.font(.caption)
                    }
                }
            }.padding(10)
        }
    }
    private var yDomain: ClosedRange<Double> {
        if !scaleLabels.isEmpty { return -0.25...(Double(scaleLabels.count - 1) + 0.25) }
        let values = rows.flatMap { row in
            [row["min"].numberValue, row["max"].numberValue].compactMap { $0 }.map { $0 / divisor }
        }
        let bounds = [referenceBand["lower"].numberValue, referenceBand["upper"].numberValue].compactMap { $0 }.map { $0 / divisor }
        return ChartValueScale.domain(values: values + bounds)
    }
    private var summary: JSONValue? {
        // Display the envelope of the visible server-computed ranges, not raw samples.
        guard let lower = rows.compactMap({ $0["min"].numberValue }).min(),
              let upper = rows.compactMap({ $0["max"].numberValue }).max() else { return nil }
        return .object(["min": .number(lower), "max": .number(upper)])
    }
    private var latest: JSONValue? {
        ChartPeriod.allCases.flatMap { ranges[$0.rawValue].arrayValue }.filter {
            $0["unit"].stringValue == unit && !hiddenSources.contains($0["source"].stringValue)
        }.max { ($0["last_at"].numberValue ?? 0) < ($1["last_at"].numberValue ?? 0) }
    }
    private var displayUnit: String {
        if !scaleLabels.isEmpty { return unit.isEmpty ? "" : HistoricalValue.displayUnit(unit, kind: metricKind) }
        return heartRate ? "BPM" : divisor == 3600 ? "Hours" : HistoricalValue.displayUnit(unit.isEmpty ? "Unit Not Specified" : unit, kind: metricKind)
    }
    private var colors: [Color] {
        sourceKeys.enumerated().map { heartRate && $0.offset == 0 ? .pink : SourceLegend.colors[$0.offset % SourceLegend.colors.count] }
    }
    private func color(_ row: JSONValue) -> Color {
        if let index = components.firstIndex(where: { $0["id"] == row["component"] }) {
            return SourceLegend.colors[index % SourceLegend.colors.count]
        }
        guard let index = sourceKeys.firstIndex(of: row["source"].stringValue) else { return .primary }
        return colors[index]
    }
    private func number(_ value: Double) -> String {
        if let level = Int(exactly: value), scaleLabels.indices.contains(level) { return uiLabel(scaleLabels[level]) }
        return (value / divisor).formatted(.number.precision(.fractionLength(0...(heartRate ? 0 : 2))))
    }
    private func valueLabel(_ row: JSONValue) -> String {
        let lower = row["min"].numberValue ?? 0
        let upper = row["max"].numberValue ?? lower
        return lower == upper ? number(lower) : [number(lower), number(upper)].joined(separator: isBinary ? " · " : "–")
    }
    private func latestLabel(_ row: JSONValue) -> String? {
        if let low = row["latest_min"].numberValue, let high = row["latest_max"].numberValue {
            return valueLabel(.object(["min": .number(low), "max": .number(high)]))
        }
        return row["latest_value"].numberValue.map(number)
    }
    private func intervalLabel(_ row: JSONValue?) -> String {
        let start = row?["start_at"].numberValue ?? active.start
        let end = row?["end_at"].numberValue ?? active.start + active.length
        if active.period == .all {
            let archive = ranges[ChartPeriod.all.rawValue].arrayValue.filter { $0["unit"].stringValue == unit }
            let first = row?["first_at"].numberValue ?? archive.compactMap { $0["first_at"].numberValue }.min() ?? start
            let last = row?["last_at"].numberValue ?? archive.compactMap { $0["last_at"].numberValue }.max() ?? end - 1
            return formattedInterval(from: first, to: last)
        }
        let formatter = DateIntervalFormatter()
        formatter.locale = InterfaceLanguageSettings.shared.language.locale
        formatter.calendar = calendar
        formatter.timeZone = timeZone
        formatter.dateStyle = .medium
        formatter.timeStyle = active.period == .hour || (selected != nil && active.period == .day) ? .short : .none
        if selected != nil && active.period == .hour {
            let single = DateFormatter()
            single.locale = InterfaceLanguageSettings.shared.language.locale
            single.calendar = calendar; single.timeZone = timeZone
            single.dateStyle = .medium; single.timeStyle = .short
            return single.string(from: Date(timeIntervalSince1970: start))
        }
        let displayedEnd = selected != nil && active.period == .day ? end : end - 1
        return formatter.string(from: Date(timeIntervalSince1970: start), to: Date(timeIntervalSince1970: displayedEnd))
    }
    private func formattedInterval(from start: Double, to end: Double) -> String {
        let formatter = DateIntervalFormatter()
        formatter.locale = InterfaceLanguageSettings.shared.language.locale
        formatter.calendar = calendar
        formatter.timeZone = timeZone
        formatter.dateStyle = .medium
        return formatter.string(from: Date(timeIntervalSince1970: start), to: Date(timeIntervalSince1970: end))
    }
    private var segments: [JSONValue] {
        let deviceNames = Dictionary(uniqueKeysWithValues: sourceKeys.map { key in
            (key, model.sourceLabel(key, name: names[key] ?? key))
        })
        return ChartRangeSegments.segments(rows: rows, names: deviceNames)
    }
    private func exposedEnd(_ row: JSONValue, lower: Bool) -> Bool {
        let edge = row[lower ? "display_min" : "display_max"]
        return !segments.contains { other in
            other["component"] == row["component"] && other["start_at"] == row["start_at"] && other["end_at"] == row["end_at"] &&
            other["display_min"] != other["display_max"] &&
            other[lower ? "display_max" : "display_min"] == edge
        }
    }
    private func barWidth(plotWidth: Double) -> Double {
        let slots = rows.map { row in
            let duration = (row["end_at"].numberValue ?? 0) - (row["start_at"].numberValue ?? 0)
            return plotWidth * duration / (plotEnd - plotStart) * 0.8
        }
        return max(0.8, min(8, (slots.min() ?? 8 / 0.85) * 0.85))
    }
    private var tickDates: [Date] {
        if active.period == .all {
            return ChartWindow.historyYearTicks(from: plotStart, to: plotEnd, calendar: calendar)
        }
        let step = active.period == .hour ? 900.0 : active.period == .day ? 21600.0 : (plotEnd - plotStart) / 4
        return (0..<4).map { Date(timeIntervalSince1970: plotStart + Double($0) * step) }
    }
    private func move(_ direction: Int) {
        var value = active
        value.move(direction, calendar: calendar)
        window = value
        selected = nil
    }
    #if canImport(Charts)
    private func choose(at point: CGPoint, proxy: ChartProxy, geometry: GeometryProxy) {
        guard let anchor = proxy.plotFrame else { return }
        let frame = geometry[anchor]
        guard frame.insetBy(dx: -8, dy: -8).contains(point), frame.width > 0, frame.height > 0 else { return }
        let x = min(max(point.x - frame.minX, 0), frame.width)
        let y = min(max(point.y - frame.minY, 0), frame.height)
        guard let date: Date = proxy.value(atX: x), let value: Double = proxy.value(atY: y) else { return }
        selected = ChartRangeSegments.selection(rows: segments, time: date.timeIntervalSince1970,
            value: value * divisor, secondsPerPoint: (plotEnd - plotStart) / frame.width,
            unitsPerPoint: (yDomain.upperBound - yDomain.lowerBound) * divisor / frame.height)
    }

    #endif

    private func tickLabel(_ date: Date) -> String {
        if active.period == .all { return String(calendar.component(.year, from: date)) }
        let formatter = DateFormatter()
        formatter.timeZone = timeZone
        formatter.dateFormat = active.period == .hour ? "h:mm a" : active.period == .day ? "h a" : active.period == .week ? "EEE" : active.period == .month ? "d" : "MMM"
        return formatter.string(from: date)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Picker(uiText("Time range"), selection: Binding(get: { active.period }, set: { period in
                var value = active; value.select(period, calendar: calendar); window = value; selected = nil
            })) {
                ForEach(ChartPeriod.allCases.filter { showsHour || $0 != .hour }, id: \.self) { period in
                    Text(uiLabel(period.rawValue)).accessibilityLabel(Text(uiLabel(period.title))).tag(period)
                }
            }.pickerStyle(.segmented)
            VStack(alignment: .leading, spacing: 3) {
                Text(isBinary ? uiText("Result") : selected == nil ? uiText("RANGE") : uiText("SELECTED RANGE")).font(.caption).foregroundStyle(.secondary)
                if !components.isEmpty && selected == nil {
                    ForEach(Array(components.filter { !hiddenComponents.contains($0["id"].stringValue) }.enumerated()), id: \.offset) { _, component in
                        let values = rows.filter { $0["component"] == component["id"] }
                        HStack {
                            Text(component["title"].stringValue).font(.subheadline)
                            Spacer()
                            if let low = values.compactMap({ $0["min"].numberValue }).min(), let high = values.compactMap({ $0["max"].numberValue }).max() {
                                Text("\(number(low))–\(number(high)) \(displayUnit)").font(.headline)
                            } else { Text("—") }
                        }
                    }
                } else {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Text((selected ?? summary).map(valueLabel) ?? (hiddenSources.count == sourceKeys.count && !sourceKeys.isEmpty ? uiText("No sources selected") : uiText("No data")))
                        .font(.system(size: 34, weight: .regular, design: .rounded)).minimumScaleFactor(0.6)
                        .accessibilityIdentifier("chart-range-value")
                    if !displayUnit.isEmpty { Text(displayUnit).font(.headline).foregroundStyle(.secondary) }
                }
                }
                Text(intervalLabel(selected)).font(.subheadline).foregroundStyle(.secondary)
                    .accessibilityIdentifier("chart-date-range")
                if let selected {
                    HStack(spacing: 5) {
                        Circle().fill(color(selected)).frame(width: 7, height: 7)
                        if !components.isEmpty { Text(componentName(selected)).font(.caption) }
                        Text(model.sourceLabel(selected["source"].stringValue, name: names[selected["source"].stringValue] ?? selected["source"].stringValue)).font(.caption)
                    }
                }
            }.frame(maxWidth: .infinity, alignment: .leading)
                .frame(minHeight: 112, alignment: .topLeading)
                .padding(10)
                .background(selected == nil ? Color.clear : Color.secondary.opacity(0.16), in: RoundedRectangle(cornerRadius: 12))
            GeometryReader { geometry in
                let width = barWidth(plotWidth: max(1, geometry.size.width - 36))
                #if os(Android)
                AndroidRangePlot(rows: segments, referenceBand: referenceBand, scaleLabels: scaleLabels, isBinary: isBinary, domain: yDomain, start: plotStart, length: plotEnd - plotStart,
                    divisor: divisor, width: width, ticks: tickDates.map { ($0.timeIntervalSince1970, tickLabel($0)) },
                    showsYearTicks: active.period == .all,
                    color: color, exposedEnd: exposedEnd, selected: $selected, move: move)
                #else
                Chart {
                    if referenceBand != .null {
                        RectangleMark(xStart: .value("Start", Date(timeIntervalSince1970: plotStart)),
                            xEnd: .value("End", Date(timeIntervalSince1970: plotEnd)),
                            yStart: .value("Lower", referenceBand["lower"].numberValue.map { $0 / divisor } ?? yDomain.lowerBound),
                            yEnd: .value("Upper", referenceBand["upper"].numberValue.map { $0 / divisor } ?? yDomain.upperBound))
                            .foregroundStyle(Color.pink.opacity(0.18))
                        ForEach([referenceBand["lower"].numberValue, referenceBand["upper"].numberValue].compactMap { $0 }, id: \.self) { value in
                            RuleMark(y: .value("Threshold", value / divisor))
                                .foregroundStyle(Color.pink).lineStyle(StrokeStyle(lineWidth: 1, dash: [3, 3]))
                                .annotation(position: .top, alignment: .trailing) { Text(number(value)).font(.caption2).foregroundStyle(Color.pink) }
                        }
                    }
                    ForEach(Array(segments.enumerated()), id: \.offset) { _, row in
                        let lower = (row["display_min"].numberValue ?? 0) / divisor
                        let upper = (row["display_max"].numberValue ?? 0) / divisor
                        let date = Date(timeIntervalSince1970: ChartRangeSegments.position(row))
                        if isBinary {
                            PointMark(x: .value("Time", date), y: .value("Result", lower))
                                .symbol { BinaryResultSymbol(value: lower, positiveColor: color(row)) }
                                .accessibilityValue(number(lower))
                        } else if lower != upper {
                            RuleMark(x: .value("Time", date), yStart: .value("Minimum", lower), yEnd: .value("Maximum", upper))
                                .lineStyle(StrokeStyle(lineWidth: width, lineCap: .butt)).foregroundStyle(color(row))
                                .accessibilityLabel(model.sourceLabel(row["source"].stringValue))
                                .accessibilityValue("\(valueLabel(row)) \(displayUnit)")
                            if exposedEnd(row, lower: true) {
                                PointMark(x: .value("Time", date), y: .value("Minimum", lower))
                                    .symbol { Circle().fill(color(row)).frame(width: width, height: width) }
                                    .accessibilityHidden(true)
                            }
                            if exposedEnd(row, lower: false) {
                                PointMark(x: .value("Time", date), y: .value("Maximum", upper))
                                    .symbol { Circle().fill(color(row)).frame(width: width, height: width) }
                                    .accessibilityHidden(true)
                            }
                        } else {
                            PointMark(x: .value("Time", date), y: .value("Value", lower))
                                .symbol { Circle().fill(color(row)).frame(width: width, height: width) }
                                .accessibilityValue("\(valueLabel(row)) \(displayUnit)")
                        }
                    }
                    if let selected {
                        RuleMark(x: .value("Selected time", Date(timeIntervalSince1970: ChartRangeSegments.position(selected))))
                            .foregroundStyle(.secondary.opacity(0.5)).lineStyle(StrokeStyle(lineWidth: 1))
                    }
                }
                .chartXScale(domain: Date(timeIntervalSince1970: plotStart)...Date(timeIntervalSince1970: plotEnd))
                .chartYScale(domain: yDomain)
                .chartLegend(.hidden)
                .chartPlotStyle { $0.clipped() }
                .chartXAxis {
                    AxisMarks(values: tickDates) { value in
                        AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5, dash: [2, 3]))
                        if let date = value.as(Date.self) {
                            let isFirstYear = active.period == .all && date.timeIntervalSince1970 == plotStart
                            AxisValueLabel(anchor: isFirstYear ? .topLeading : nil) {
                                switch active.period {
                                case .hour: Text(date, format: .dateTime.hour().minute())
                                case .day: Text(date, format: .dateTime.hour())
                                case .week: Text(date, format: .dateTime.weekday(.abbreviated))
                                case .month: Text(date, format: .dateTime.day())
                                case .halfYear, .year: Text(date, format: .dateTime.month(.abbreviated))
                                case .all: Text(tickLabel(date))
                                }
                            }
                        }
                    }
                }
                .chartYAxis {
                    if scaleLabels.isEmpty {
                        AxisMarks(position: .trailing, values: .automatic(desiredCount: 4))
                    } else {
                        AxisMarks(position: .trailing, values: scaleLabels.indices.map(Double.init)) { tick in
                            AxisGridLine()
                            if let value = tick.as(Double.self) {
                                AxisValueLabel {
                                    if isBinary { BinaryResultSymbol(value: value, positiveColor: .primary) }
                                    else { Text(number(value)) }
                                }
                            }
                        }
                    }
                }
                .chartOverlay { proxy in
                    GeometryReader { overlay in
                        Color.clear
                    #if !os(Android)
                    .contentShape(Rectangle())
                    #endif
                            .onTapGesture { point in choose(at: point, proxy: proxy, geometry: overlay) }

                    }
                }
                .simultaneousGesture(DragGesture(minimumDistance: 24).onEnded { drag in
                    guard abs(drag.translation.width) > abs(drag.translation.height) * 1.5 else { return }
                    move(drag.translation.width > 0 ? -1 : 1)
                })
                .accessibilityIdentifier("metric-range-chart")
                .accessibilityAdjustableAction { move($0 == .increment ? 1 : -1) }
                #endif
            }.frame(height: 250)
            let selectedRecords = selectedEvidence
            if !selectedRecords.isEmpty {
                NavigationLink(uiText("Historical Values")) {
                    List {
                        MetricHistoricalValuesSection(model: model, records: selectedRecords, points: [])
                    }.mobileNavigationTitle(uiText("Historical Values"))
                }
            }
            if components.isEmpty, let latest, let at = latest["last_at"].numberValue, let value = latestLabel(latest) {
                HStack {
                    Text(uiText("Latest: \(uiDate(Date(timeIntervalSince1970: at), dateStyle: calendar.isDateInToday(Date(timeIntervalSince1970: at)) ? .omitted : .abbreviated, timeStyle: .shortened))"))
                    Spacer()
                    Text([value, displayUnit].filter { !$0.isEmpty }.joined(separator: " "))
                }.font(.subheadline).padding(12).background(Color.secondary.opacity(0.16), in: Capsule())
            }
            ForEach(Array(sourceKeys.enumerated()), id: \.element) { index, key in
                Button {
                    if hiddenSources.contains(key) { hiddenSources.remove(key) }
                    else { hiddenSources.insert(key) }
                    selected = nil
                } label: {
                    HStack(spacing: 8) {
                        #if os(Android)
                        if hiddenSources.contains(key) {
                            Circle().stroke(Color.secondary, lineWidth: 1.5).frame(width: 17, height: 17)
                        } else {
                            Image(systemName: "checkmark.circle.fill").foregroundStyle(components.isEmpty ? colors[index] : Color.secondary)
                        }
                        #else
                        Image(systemName: hiddenSources.contains(key) ? "circle" : "checkmark.circle.fill")
                            .foregroundStyle(hiddenSources.contains(key) || !components.isEmpty ? Color.secondary : colors[index])
                        #endif
                        Text(model.sourceLabel(key, name: names[key] ?? key))
                            .foregroundStyle(hiddenSources.contains(key) ? .secondary : .primary)
                        Spacer(minLength: 0)
                    }.font(.subheadline).frame(minHeight: 44)
                    #if !os(Android)
                    .contentShape(Rectangle())
                    #endif
                }.buttonStyle(.borderless)
                    .accessibilityIdentifier("chart-source-" + key)
                    .accessibilityValue(hiddenSources.contains(key) ? "Hidden" : "Shown")
                    #if !os(Android)
                    .accessibilityHint(uiText("Double tap to toggle this source in the chart"))
                    #endif
            }
            if !components.isEmpty {
                ForEach(Array(components.enumerated()), id: \.offset) { index, component in
                    Button {
                        let key = component["id"].stringValue
                        if hiddenComponents.contains(key) { hiddenComponents.remove(key) } else { hiddenComponents.insert(key) }
                        selected = nil
                    } label: {
                        HStack {
                            Circle().fill(hiddenComponents.contains(component["id"].stringValue) ? Color.secondary : SourceLegend.colors[index % SourceLegend.colors.count]).frame(width: 10, height: 10)
                            Text(component["title"].stringValue)
                            Spacer()
                            let reading = ranges["latest_reading"]
                            if !hiddenSources.contains(reading["source"].stringValue), let value = reading["values"][component["id"].stringValue].numberValue {
                                Text("\(number(value)) \(displayUnit)")
                            } else { Text("—") }
                        }.frame(minHeight: 44)
                    }.buttonStyle(.plain)
                    let days = ReferenceLevels.visibleDays(component["chart_ranges"]["reference_days"].arrayValue, start: plotStart, end: plotEnd, unit: unit, hiddenSources: hiddenSources)
                    let levels = ReferenceLevels.levels(days: days, names: Dictionary(uniqueKeysWithValues: sourceKeys.map { ($0, model.sourceLabel($0, name: names[$0] ?? $0)) }))
                    if !levels.isEmpty {
                        HStack {
                            Text(uiText("\(component["title"].stringValue) · Reference Levels")).font(.subheadline)
                            ReferenceGuideButton {
                                referenceSelection = ReferenceGuideSelection(guidance: component["reference_guidance"], assessment: ReferenceLevels.latestAssessment(days))
                            }
                        }
                        intervalRows(levels, component: component["id"].stringValue)
                    } else { Text(uiText("No reference level")).font(.caption).foregroundStyle(.secondary) }
                }
                if !hiddenSources.contains(ranges["latest_reading"]["source"].stringValue), let at = ranges["latest_reading"]["at"].numberValue {
                    Text(uiText("Latest record: \(Date(timeIntervalSince1970: at).formatted())")).font(.caption).foregroundStyle(.secondary)
                }
            } else if !referenceLevels.isEmpty {
                HStack(spacing: 4) {
                    Text(uiText("Reference Levels")).font(.subheadline)
                    ReferenceGuideButton {
                        referenceSelection = ReferenceGuideSelection(guidance: guidance, assessment: (selected ?? rows.max { ($0["last_at"].numberValue ?? 0) < ($1["last_at"].numberValue ?? 0) })?["reference_assessment"] ?? .null)
                    }
                }
                intervalRows(referenceLevels, component: "")
            } else {
                Text(uiText("No reference level")).font(.subheadline).foregroundStyle(.secondary)
            }


        }.navigationDestination(item: $referenceSelection) { selection in
            ReferenceGuidePage(model: model, guidance: selection.guidance, assessment: selection.assessment)
        }.task(id: active) { onWindowChange?(active) }
        .onChange(of: timestamps) { _, _ in
            window = ChartWindow(timestamps: timestamps, period: active.period, calendar: calendar); selected = nil
        }
    }
}


struct BinaryResultSymbol: View {
    let value: Double
    let positiveColor: Color

    var body: some View {
        Text(value == 0 ? "×" : "+")
            .font(.system(size: 15, weight: .bold))
            .foregroundStyle(value == 0 ? Color.red : positiveColor)
            .accessibilityLabel(uiText(value == 0 ? "Negative" : "Positive"))
    }
}
