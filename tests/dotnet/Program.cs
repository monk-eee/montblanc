using System.Diagnostics;
using System.Diagnostics.Metrics;
using Microsoft.Extensions.Logging;
using OpenTelemetry;
using OpenTelemetry.Exporter.Geneva;
using OpenTelemetry.Logs;
using OpenTelemetry.Metrics;
using OpenTelemetry.Resources;
using OpenTelemetry.Trace;

if (args.Length != 2)
{
    throw new ArgumentException("Expected Fluent and MDM Unix-socket paths.");
}

var fields = new Dictionary<string, object>
{
    ["cloud.role"] = "probe-service",
    ["cloud.roleInstance"] = "probe-instance",
};
var fluent = $"Endpoint=unix:{args[0]}";
using var tracer = Sdk.CreateTracerProviderBuilder()
    .SetResourceBuilder(ResourceBuilder.CreateDefault().AddService("probe-service"))
    .AddSource("Montblanc.Probe")
    .AddGenevaTraceExporter(options =>
    {
        options.ConnectionString = fluent;
        options.PrepopulatedFields = fields;
    })
    .Build();
using var loggerFactory = LoggerFactory.Create(builder => builder.AddOpenTelemetry(options =>
{
    options.IncludeFormattedMessage = true;
    options.AddGenevaLogExporter(exporter =>
    {
        exporter.ConnectionString = fluent;
        exporter.PrepopulatedFields = fields;
    });
}));
using var source = new ActivitySource("Montblanc.Probe");
using (var activity = source.StartActivity("sdk-span", ActivityKind.Server))
{
    if (activity is null)
    {
        throw new InvalidOperationException("The Geneva trace exporter was not enabled.");
    }

    activity.SetTag("probe.custom", 42);
    activity.SetStatus(ActivityStatusCode.Error, "synthetic probe error");
    loggerFactory.CreateLogger("Montblanc.Probe").LogInformation("Geneva SDK probe {ProbeId}", "local");
}

if (!tracer.ForceFlush())
{
    throw new InvalidOperationException("Geneva trace flush failed.");
}

using var metrics = Sdk.CreateMeterProviderBuilder()
    .AddMeter("Montblanc.Probe")
    .AddGenevaMetricExporter(options =>
    {
        options.ConnectionString = $"Endpoint=unix:{args[1]};Account=local-dev;Namespace=Probe";
        options.PrepopulatedMetricDimensions = fields;
    })
    .Build();
using var meter = new Meter("Montblanc.Probe");
meter.CreateCounter<long>("probe.counter").Add(7, new KeyValuePair<string, object?>("region", "local"));
meter.CreateObservableGauge("probe.gauge", () => -2.5);
var histogram = meter.CreateHistogram<double>("probe.histogram");
histogram.Record(2);
histogram.Record(8);
if (!metrics.ForceFlush())
{
    throw new InvalidOperationException("Geneva metric flush failed.");
}

Console.WriteLine("Geneva SDK probe sent");
