package main

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"slices"
	"strconv"

	modal "github.com/modal-labs/modal-client/go"
	pb "github.com/modal-labs/modal-client/go/proto/modal_proto"
	"google.golang.org/grpc"
	"google.golang.org/grpc/credentials"
	"google.golang.org/grpc/metadata"
	"google.golang.org/protobuf/types/known/timestamppb"
)

const modalAPI = "api.modal.com:443"

func signed(ctx context.Context) context.Context {
	return metadata.AppendToOutgoingContext(ctx,
		"x-modal-client-type", strconv.Itoa(int(pb.ClientType_CLIENT_TYPE_LIBMODAL_GO)),
		"x-modal-client-version", "1.0.0",
		"x-modal-token-id", os.Getenv("MODAL_TOKEN_ID"),
		"x-modal-token-secret", os.Getenv("MODAL_TOKEN_SECRET"),
	)
}

func bill(ctx context.Context, c *modal.Client, req *billRequest) (*billReply, error) {
	a, err := app(ctx, c)
	if err != nil {
		return nil, err
	}
	conn, err := grpc.NewClient(modalAPI, grpc.WithTransportCredentials(credentials.NewTLS(nil)))
	if err != nil {
		return nil, err
	}
	defer conn.Close()
	items, err := pb.NewModalClientClient(conn).WorkspaceBillingReport(signed(ctx), pb.WorkspaceBillingReportRequest_builder{
		StartTimestamp: &timestamppb.Timestamp{Seconds: req.From},
		EndTimestamp:   &timestamppb.Timestamp{Seconds: req.To},
		Resolution:     "h",
		AppIds:         []string{a.AppID},
	}.Build())
	if err != nil {
		return nil, err
	}
	hours := map[int64]float64{}
	for {
		item, err := items.Recv()
		if errors.Is(err, io.EOF) {
			return byHour(hours), nil
		}
		if err != nil {
			return nil, err
		}
		if item.GetObjectId() != a.AppID {
			continue
		}
		usd, err := strconv.ParseFloat(item.GetCost(), 64)
		if err != nil {
			return nil, fmt.Errorf("Modal billed %q: %w", item.GetCost(), err)
		}
		hours[item.GetInterval().GetSeconds()] += usd
	}
}

func byHour(hours map[int64]float64) *billReply {
	out := &billReply{Hours: []billedHour{}}
	for at, usd := range hours {
		out.Hours = append(out.Hours, billedHour{At: at, USD: usd})
	}
	slices.SortFunc(out.Hours, func(a, b billedHour) int { return cmp.Compare(a.At, b.At) })
	return out
}
