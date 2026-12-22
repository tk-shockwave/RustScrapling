//! Finding chart data in the page's own chart libraries.

use super::*;

/// Validate a raw JSON payload returned by [`build_chart_probe_js`].
/// Returns `Some((chart_count, raster_fallback_count))` when at least one chart
/// or raster fallback was extracted.
pub fn validate_chart_probe_payload(raw: &Value) -> Option<(usize, usize)> {
    let obj = raw.as_object()?;
    let chart_count = obj
        .get("charts")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let fallback_count = obj
        .get("raster_fallbacks")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if chart_count == 0 && fallback_count == 0 {
        None
    } else {
        Some((chart_count, fallback_count))
    }
}

/// Build the CDP JavaScript probe that extracts raw data directly from
/// Chart.js, ECharts, Highcharts, Plotly, ApexCharts, and Vega-Lite instances
/// plus bounding-box fallback metadata for unextractable `<canvas>` / `<img>` charts (#290).
pub fn build_chart_probe_js() -> String {
    r#"(() => {
  const charts = [];
  const rasterFallbacks = [];
  const capturedElements = new Set();

  function safeText(v) {
    if (v === null || v === undefined) return null;
    if (typeof v === 'string') {
      const t = v.replace(/\s+/g, ' ').trim();
      return t || null;
    }
    if (typeof v === 'number' || typeof v === 'boolean') return String(v);
    if (Array.isArray(v)) {
      const joined = v.map(safeText).filter(Boolean).join(' ');
      return joined || null;
    }
    if (typeof v === 'object' && typeof v.text === 'string') return safeText(v.text);
    return null;
  }

  function selectorFor(el) {
    if (!el || el.nodeType !== 1) return null;
    if (el.id) return '#' + el.id;
    const tag = (el.tagName || '').toLowerCase();
    const cls = typeof el.className === 'string'
      ? el.className.trim().split(/\s+/).filter(Boolean).slice(0, 2).join('.')
      : '';
    return cls ? tag + '.' + cls : tag;
  }

  function boundsFor(el) {
    if (!el || typeof el.getBoundingClientRect !== 'function') return null;
    const r = el.getBoundingClientRect();
    if (!r || r.width <= 0 || r.height <= 0) return null;
    return { x: Math.round(r.x * 100) / 100, y: Math.round(r.y * 100) / 100, width: Math.round(r.width * 100) / 100, height: Math.round(r.height * 100) / 100 };
  }

  function nearbyContext(el) {
    let caption = null;
    let heading = null;
    try {
      const fig = el && el.closest ? el.closest('figure') : null;
      if (fig) {
        const fc = fig.querySelector('figcaption');
        if (fc) caption = safeText(fc.textContent);
      }
      let cur = el;
      for (let depth = 0; cur && depth < 6 && !heading; depth++) {
        let prev = cur.previousElementSibling;
        while (prev && !heading) {
          if (/^H[1-6]$/.test(prev.tagName)) heading = safeText(prev.textContent);
          prev = prev.previousElementSibling;
        }
        cur = cur.parentElement;
      }
    } catch (_) {}
    return { caption, heading };
  }

  // 1. Chart.js (v2 / v3 / v4)
  try {
    const ChartCtor = window.Chart;
    if (ChartCtor) {
      const seenInst = new Set();
      const candidates = [];
      if (ChartCtor.instances) {
        const list = Array.isArray(ChartCtor.instances)
          ? ChartCtor.instances
          : Object.values(ChartCtor.instances);
        for (const inst of list) if (inst) candidates.push(inst);
      }
      if (typeof ChartCtor.getChart === 'function') {
        for (const c of document.querySelectorAll('canvas')) {
          const inst = ChartCtor.getChart(c);
          if (inst) candidates.push(inst);
        }
      }
      for (const inst of candidates) {
        if (!inst || seenInst.has(inst)) continue;
        seenInst.add(inst);
        const cfg = inst.config || {};
        const data = inst.data || cfg.data || {};
        const opts = inst.options || cfg.options || {};
        const el = inst.canvas || null;
        if (el) capturedElements.add(el);
        const ctx = nearbyContext(el);
        const labels = Array.isArray(data.labels) ? data.labels.map(safeText).filter((v) => v !== null) : [];
        const datasets = Array.isArray(data.datasets) ? data.datasets : [];
        const series = datasets.map((ds, idx) => ({
          name: safeText(ds && ds.label) || ('Series ' + (idx + 1)),
          values: Array.isArray(ds && ds.data) ? ds.data : [],
        }));
        const title = safeText(opts && opts.plugins && opts.plugins.title && opts.plugins.title.text)
          || safeText(opts && opts.title && opts.title.text);
        const xTitle = safeText(opts && opts.scales && opts.scales.x && opts.scales.x.title && opts.scales.x.title.text);
        const yTitle = safeText(opts && opts.scales && opts.scales.y && opts.scales.y.title && opts.scales.y.title.text);
        charts.push({
          source: 'chart_js',
          chart_type: safeText(cfg.type || (opts && opts.type)) || 'unknown',
          title,
          heading: ctx.heading,
          caption: ctx.caption,
          labels,
          x_axis: { title: xTitle, labels },
          y_axis: { title: yTitle },
          series,
          selector: selectorFor(el),
          bounds: boundsFor(el),
        });
      }
    }
  } catch (_) {}

  // 2. ECharts
  try {
    if (window.echarts && typeof window.echarts.getInstanceByDom === 'function') {
      const seenInst = new Set();
      const nodes = new Set([
        ...document.querySelectorAll('[_echarts_instance_]'),
        ...Array.from(document.querySelectorAll('canvas')).map((c) => c.parentElement && c.parentElement.parentElement).filter(Boolean),
      ]);
      for (const el of nodes) {
        const inst = window.echarts.getInstanceByDom(el);
        if (!inst || seenInst.has(inst)) continue;
        seenInst.add(inst);
        capturedElements.add(el);
        for (const c of el.querySelectorAll('canvas')) capturedElements.add(c);
        const opt = typeof inst.getOption === 'function' ? inst.getOption() : null;
        if (!opt) continue;
        const ctx = nearbyContext(el);
        const titleObj = Array.isArray(opt.title) ? opt.title[0] : opt.title;
        const xAxisObj = Array.isArray(opt.xAxis) ? opt.xAxis[0] : opt.xAxis;
        const yAxisObj = Array.isArray(opt.yAxis) ? opt.yAxis[0] : opt.yAxis;
        const labels = Array.isArray(xAxisObj && xAxisObj.data) ? xAxisObj.data.map(safeText).filter((v) => v !== null) : [];
        const rawSeries = Array.isArray(opt.series) ? opt.series : [];
        const chartType = rawSeries.length > 0 && rawSeries[0].type ? String(rawSeries[0].type) : 'unknown';
        const series = rawSeries.map((s, idx) => ({
          name: safeText(s && s.name) || ('Series ' + (idx + 1)),
          values: Array.isArray(s && s.data) ? s.data : [],
        }));
        charts.push({
          source: 'echarts',
          chart_type: chartType,
          title: safeText(titleObj && titleObj.text),
          subtitle: safeText(titleObj && titleObj.subtext),
          heading: ctx.heading,
          caption: ctx.caption,
          labels,
          x_axis: { title: safeText(xAxisObj && xAxisObj.name), labels },
          y_axis: { title: safeText(yAxisObj && yAxisObj.name) },
          series,
          selector: selectorFor(el),
          bounds: boundsFor(el),
        });
      }
    }
  } catch (_) {}

  // 3. Highcharts
  try {
    if (window.Highcharts && Array.isArray(window.Highcharts.charts)) {
      for (const ch of window.Highcharts.charts) {
        if (!ch || !ch.series) continue;
        const el = ch.renderTo || ch.container || null;
        if (el) capturedElements.add(el);
        const ctx = nearbyContext(el);
        const xAxis = Array.isArray(ch.xAxis) ? ch.xAxis[0] : ch.xAxis;
        const yAxis = Array.isArray(ch.yAxis) ? ch.yAxis[0] : ch.yAxis;
        const labels = Array.isArray(xAxis && xAxis.categories) ? xAxis.categories.map(safeText).filter((v) => v !== null) : [];
        const series = ch.series.map((s, idx) => ({
          name: safeText(s && s.name) || ('Series ' + (idx + 1)),
          values: Array.isArray(s && s.data)
            ? s.data.map((pt) => (pt && typeof pt === 'object' ? { label: safeText(pt.name || pt.category), value: pt.y } : pt))
            : (Array.isArray(s && s.yData) ? s.yData : []),
        }));
        const chartType = safeText((ch.options && ch.options.chart && ch.options.chart.type) || (ch.series[0] && ch.series[0].type)) || 'unknown';
        charts.push({
          source: 'highcharts',
          chart_type: chartType,
          title: safeText(ch.title && ch.title.textStr) || safeText(ch.options && ch.options.title && ch.options.title.text),
          subtitle: safeText(ch.subtitle && ch.subtitle.textStr),
          heading: ctx.heading,
          caption: ctx.caption,
          labels,
          x_axis: { title: safeText(xAxis && xAxis.options && xAxis.options.title && xAxis.options.title.text), labels },
          y_axis: { title: safeText(yAxis && yAxis.options && yAxis.options.title && yAxis.options.title.text) },
          series,
          selector: selectorFor(el),
          bounds: boundsFor(el),
        });
      }
    }
  } catch (_) {}

  // 4. Plotly
  try {
    for (const el of document.querySelectorAll('.js-plotly-plot')) {
      const traces = Array.isArray(el.data) ? el.data : (Array.isArray(el._fullData) ? el._fullData : null);
      if (!traces || traces.length === 0) continue;
      capturedElements.add(el);
      const layout = el.layout || el._fullLayout || {};
      const ctx = nearbyContext(el);
      const firstTrace = traces[0] || {};
      const labels = Array.isArray(firstTrace.x) ? firstTrace.x.map(safeText).filter((v) => v !== null)
        : (Array.isArray(firstTrace.labels) ? firstTrace.labels.map(safeText).filter((v) => v !== null) : []);
      const series = traces.map((tr, idx) => ({
        name: safeText(tr && tr.name) || ('Series ' + (idx + 1)),
        values: Array.isArray(tr && tr.y) ? tr.y : (Array.isArray(tr && tr.values) ? tr.values : []),
      }));
      charts.push({
        source: 'plotly',
        chart_type: safeText(firstTrace.type) || 'unknown',
        title: safeText(layout.title && (layout.title.text || layout.title)),
        heading: ctx.heading,
        caption: ctx.caption,
        labels,
        x_axis: { title: safeText(layout.xaxis && layout.xaxis.title && (layout.xaxis.title.text || layout.xaxis.title)), labels },
        y_axis: { title: safeText(layout.yaxis && layout.yaxis.title && (layout.yaxis.title.text || layout.yaxis.title)) },
        series,
        selector: selectorFor(el),
        bounds: boundsFor(el),
      });
    }
  } catch (_) {}

  // 5. ApexCharts
  try {
    const apexList = window.Apex && Array.isArray(window.Apex._chartInstances) ? window.Apex._chartInstances : [];
    for (const entry of apexList) {
      const inst = entry && entry.chart ? entry.chart : entry;
      const cfg = inst && inst.w && inst.w.config ? inst.w.config : null;
      if (!cfg) continue;
      const el = inst.el || null;
      if (el) capturedElements.add(el);
      const ctx = nearbyContext(el);
      const labels = Array.isArray(cfg.labels) && cfg.labels.length > 0
        ? cfg.labels.map(safeText).filter((v) => v !== null)
        : (Array.isArray(cfg.xaxis && cfg.xaxis.categories) ? cfg.xaxis.categories.map(safeText).filter((v) => v !== null) : []);
      const rawSeries = Array.isArray(cfg.series) ? cfg.series : [];
      const series = rawSeries.map((s, idx) => (
        typeof s === 'object' && s !== null && Array.isArray(s.data)
          ? { name: safeText(s.name) || ('Series ' + (idx + 1)), values: s.data }
          : { name: labels[idx] || ('Series ' + (idx + 1)), values: [s] }
      ));
      charts.push({
        source: 'apex_charts',
        chart_type: safeText(cfg.chart && cfg.chart.type) || 'unknown',
        title: safeText(cfg.title && cfg.title.text),
        heading: ctx.heading,
        caption: ctx.caption,
        labels,
        series,
        selector: selectorFor(el),
        bounds: boundsFor(el),
      });
    }
  } catch (_) {}

  // 6. Raster fallback for uncaptured `<canvas>` elements
  try {
    for (const canvas of document.querySelectorAll('canvas')) {
      if (capturedElements.has(canvas)) continue;
      const b = boundsFor(canvas);
      if (!b || b.width < 32 || b.height < 32) continue;
      const ctx = nearbyContext(canvas);
      rasterFallbacks.push({
        element: 'canvas',
        title: safeText(canvas.getAttribute('title') || canvas.getAttribute('aria-label')),
        caption: ctx.caption,
        heading: ctx.heading,
        selector: selectorFor(canvas),
        bounds: b,
      });
    }
  } catch (_) {}

  return { charts, raster_fallbacks: rasterFallbacks };
})()"#
        .to_owned()
}

/// Build the DOM injection script that embeds a validated CDP chart payload into
/// `<script type="application/json" data-rustscrapling-charts="1">` before `DOM.getOuterHTML`.
pub fn build_chart_inject_js(payload: &Value) -> String {
    let serialized = payload.to_string().replace("</", "<\\/");
    let js_string = serde_json::to_string(&serialized).unwrap_or_else(|_| "\"{}\"".to_owned());
    format!(
        r#"(() => {{
  const root = document.body || document.documentElement;
  if (!root) return false;
  const existing = document.querySelector('script[data-rustscrapling-charts="1"]');
  if (existing) existing.remove();
  const s = document.createElement('script');
  s.type = 'application/json';
  s.setAttribute('data-rustscrapling-charts', '1');
  s.textContent = {js_string};
  root.appendChild(s);
  return true;
}})()"#
    )
}
