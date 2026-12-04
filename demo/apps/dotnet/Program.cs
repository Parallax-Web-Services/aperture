using Microsoft.AspNetCore.HttpOverrides;

var builder = WebApplication.CreateSlimBuilder(args);
builder.WebHost.ConfigureKestrel(options => options.ListenHandle(3));
var app = builder.Build();
app.UseForwardedHeaders(new ForwardedHeadersOptions {
    ForwardedHeaders = ForwardedHeaders.XForwardedFor | ForwardedHeaders.XForwardedProto
});
app.MapGet("/healthz", () => Results.NoContent());
app.MapGet("/", () => Results.Text("dotnet\n"));
app.MapPost("/echo", async (HttpContext context) => {
    var request = context.Request;
    var response = context.Response;
    response.StatusCode = StatusCodes.Status201Created;
    response.ContentType = "application/octet-stream";
    response.Headers["X-Site"] = "dotnet";
    response.Headers["X-Site-Host"] = request.Host.Value;
    response.Headers["X-Site-Scheme"] = request.Scheme;
    response.Headers["X-Site-Client"] = context.Connection.RemoteIpAddress?.ToString();
    response.Headers["X-Site-Query"] = request.QueryString.HasValue ? request.QueryString.Value![1..] : "";
    await request.Body.CopyToAsync(response.Body);
});
app.Run();
