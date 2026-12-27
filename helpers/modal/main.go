package main

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"strings"
	"time"

	modal "github.com/modal-labs/modal-client/go"
)

const appName = "corra"

type header struct {
	Op string `json:"op"`
}

type buildImageRequest struct {
	header
	Registry string   `json:"registry"`
	Commands []string `json:"commands"`
}

type createRequest struct {
	header
	ImageID   string               `json:"image_id"`
	Runtime   modal.SandboxRuntime `json:"runtime"`
	Docker    bool                 `json:"docker"`
	CPU       float64              `json:"cpu"`
	CPULimit  float64              `json:"cpu_limit"`
	MemoryMiB int                  `json:"memory_mib"`
	MemLimit  int                  `json:"memory_limit_mib"`
	TimeoutS  int                  `json:"timeout_s"`
	Env       map[string]string    `json:"env"`
	Command   []string             `json:"command"`
	Tags      map[string]string    `json:"tags"`
}

type listRequest struct {
	header
	Tags map[string]string `json:"tags"`
}

type imageRequest struct {
	header
	ImageID string `json:"image_id"`
}

type sandboxRequest struct {
	header
	SandboxID string `json:"sandbox_id"`
}

type billRequest struct {
	header
	From int64 `json:"from"`
	To   int64 `json:"to"`
}

type billedHour struct {
	At  int64   `json:"at"`
	USD float64 `json:"usd"`
}

type billReply struct {
	Hours []billedHour `json:"hours"`
}

type imageReply struct {
	ImageID string `json:"image_id"`
}

type sandboxReply struct {
	SandboxID string `json:"sandbox_id"`
}

type listReply struct {
	SandboxIDs []string `json:"sandbox_ids"`
}

type okReply struct {
	OK bool `json:"ok"`
}

type statusReply struct {
	Status   string `json:"status"`
	ExitCode *int   `json:"exit_code,omitempty"`
}

type errorReply struct {
	Error string `json:"error"`
}

type op struct {
	request func() any
	reply   func() any
	run     func(context.Context, *modal.Client, any) (any, error)
}

func handle[Req, Reply any](f func(context.Context, *modal.Client, *Req) (*Reply, error)) op {
	return op{
		request: func() any { return new(Req) },
		reply:   func() any { return new(Reply) },
		run: func(ctx context.Context, c *modal.Client, req any) (any, error) {
			return f(ctx, c, req.(*Req))
		},
	}
}

var ops = map[string]op{
	"build_image":  handle(buildImage),
	"create":       handle(create),
	"list":         handle(list),
	"delete_image": handle(deleteImage),
	"status":       handle(status),
	"terminate":    handle(terminate),
	"snapshot":     handle(snapshot),
	"bill":         handle(bill),
}

func decodeStrict(data []byte, v any) error {
	dec := json.NewDecoder(bytes.NewReader(data))
	dec.DisallowUnknownFields()
	return dec.Decode(v)
}

func parse(data []byte) (op, any, error) {
	var h header
	if err := json.Unmarshal(data, &h); err != nil {
		return op{}, nil, err
	}
	o, ok := ops[h.Op]
	if !ok {
		return op{}, nil, fmt.Errorf("unknown op %q", h.Op)
	}
	req := o.request()
	if err := decodeStrict(data, req); err != nil {
		return op{}, nil, err
	}
	return o, req, nil
}

func dnsReset(path string) string {
	return fmt.Sprintf("if [ -L %[1]s ] || [ ! -e %[1]s ]; then rm -f %[1]s && : > %[1]s; fi", path)
}

func resetDNS(ctx context.Context, sb *modal.Sandbox) error {
	p, err := sb.Exec(ctx, []string{"sh", "-c", dnsReset("/etc/resolv.conf")}, &modal.SandboxExecParams{
		Stdout:  modal.Ignore,
		Stderr:  modal.Ignore,
		Timeout: 30 * time.Second,
	})
	if err != nil {
		return err
	}
	code, err := p.Wait(ctx, nil)
	if err != nil {
		return err
	}
	if code != 0 {
		return fmt.Errorf("exit code %d", code)
	}
	return nil
}

func createParams(req *createRequest, timeout time.Duration) *modal.SandboxCreateParams {
	p := &modal.SandboxCreateParams{
		CPU:            req.CPU,
		CPULimit:       req.CPULimit,
		MemoryMiB:      req.MemoryMiB,
		MemoryLimitMiB: req.MemLimit,
		Runtime:        req.Runtime,
		Timeout:        timeout,
		Env:            req.Env,
		Command:        req.Command,
		Tags:           req.Tags,
	}
	if req.Docker {
		p.ExperimentalOptions = map[string]any{"enable_docker": true}
	}
	return p
}

func notFound(err error) bool {
	return err != nil && strings.Contains(err.Error(), "not found")
}

func app(ctx context.Context, c *modal.Client) (*modal.App, error) {
	return c.Apps.FromName(ctx, appName, &modal.AppFromNameParams{CreateIfMissing: true})
}

func buildImage(ctx context.Context, c *modal.Client, req *buildImageRequest) (*imageReply, error) {
	a, err := app(ctx, c)
	if err != nil {
		return nil, err
	}
	img := c.Images.FromRegistry(req.Registry, nil)
	if len(req.Commands) > 0 {
		img = img.DockerfileCommands(req.Commands, nil)
	}
	built, err := img.Build(ctx, a, nil)
	if err != nil {
		return nil, err
	}
	return &imageReply{ImageID: built.ImageID}, nil
}

func create(ctx context.Context, c *modal.Client, req *createRequest) (*sandboxReply, error) {
	a, err := app(ctx, c)
	if err != nil {
		return nil, err
	}
	img, err := c.Images.FromID(ctx, req.ImageID, nil)
	if err != nil {
		return nil, err
	}
	timeout := time.Duration(req.TimeoutS) * time.Second
	if timeout == 0 {
		timeout = 24 * time.Hour
	}
	sb, err := c.Sandboxes.Create(ctx, a, img, createParams(req, timeout))
	if err != nil {
		return nil, err
	}
	return &sandboxReply{SandboxID: sb.SandboxID}, nil
}

func list(ctx context.Context, c *modal.Client, req *listRequest) (*listReply, error) {
	a, err := app(ctx, c)
	if err != nil {
		return nil, err
	}
	it, err := c.Sandboxes.List(ctx, &modal.SandboxListParams{AppID: a.AppID, Tags: req.Tags})
	if err != nil {
		return nil, err
	}
	ids := []string{}
	for sb, err := range it {
		if err != nil {
			return nil, err
		}
		ids = append(ids, sb.SandboxID)
	}
	return &listReply{SandboxIDs: ids}, nil
}

func deleteImage(ctx context.Context, c *modal.Client, req *imageRequest) (*okReply, error) {
	if err := c.Images.Delete(ctx, req.ImageID, nil); err != nil && !notFound(err) {
		return nil, err
	}
	return &okReply{OK: true}, nil
}

func snapshotStatus(ctx context.Context, c *modal.Client, id string) (*statusReply, error) {
	_, err := c.Images.FromID(ctx, id, nil)
	if notFound(err) {
		return &statusReply{Status: "gone"}, nil
	}
	if err != nil {
		return nil, err
	}
	return &statusReply{Status: "asleep"}, nil
}

func status(ctx context.Context, c *modal.Client, req *sandboxRequest) (*statusReply, error) {
	if strings.HasPrefix(req.SandboxID, "im-") {
		return snapshotStatus(ctx, c, req.SandboxID)
	}
	sb, err := c.Sandboxes.FromID(ctx, req.SandboxID, nil)
	if notFound(err) {
		return &statusReply{Status: "gone"}, nil
	}
	if err != nil {
		return nil, err
	}
	code, err := sb.Poll(ctx, nil)
	if notFound(err) {
		return &statusReply{Status: "gone"}, nil
	}
	if err != nil {
		return nil, err
	}
	if code == nil {
		return &statusReply{Status: "running"}, nil
	}
	return &statusReply{Status: "gone", ExitCode: code}, nil
}

func terminate(ctx context.Context, c *modal.Client, req *sandboxRequest) (*okReply, error) {
	sb, err := c.Sandboxes.FromID(ctx, req.SandboxID, nil)
	if notFound(err) {
		return &okReply{OK: true}, nil
	}
	if err != nil {
		return nil, err
	}
	if _, err := sb.Terminate(ctx, nil); err != nil && !notFound(err) {
		return nil, err
	}
	return &okReply{OK: true}, nil
}

func snapshot(ctx context.Context, c *modal.Client, req *sandboxRequest) (*imageReply, error) {
	sb, err := c.Sandboxes.FromID(ctx, req.SandboxID, nil)
	if err != nil {
		return nil, err
	}
	if err := resetDNS(ctx, sb); err != nil {
		fmt.Fprintf(os.Stderr, "couldn't check /etc/resolv.conf before the snapshot: %v\n", err)
	}
	img, err := sb.SnapshotFilesystem(ctx, &modal.SandboxSnapshotFilesystemParams{
		Timeout: 10 * time.Minute,
		TTL:     modal.NoExpiryTTL,
	})
	if err != nil {
		return nil, err
	}
	return &imageReply{ImageID: img.ImageID}, nil
}

func fail(err error) {
	json.NewEncoder(os.Stdout).Encode(errorReply{Error: err.Error()})
	os.Exit(1)
}

func main() {
	data, err := io.ReadAll(os.Stdin)
	if err != nil {
		fail(fmt.Errorf("bad request: %w", err))
	}
	o, req, err := parse(data)
	if err != nil {
		fail(fmt.Errorf("bad request: %w", err))
	}
	ctx, cancel := context.WithTimeout(context.Background(), 40*time.Minute)
	defer cancel()

	client, err := modal.NewClientWithOptions(&modal.ClientParams{
		TokenID:     os.Getenv("MODAL_TOKEN_ID"),
		TokenSecret: os.Getenv("MODAL_TOKEN_SECRET"),
	})
	if err != nil {
		fail(err)
	}
	defer client.Close()

	out, err := o.run(ctx, client, req)
	if err != nil {
		fail(err)
	}
	json.NewEncoder(os.Stdout).Encode(out)
}
