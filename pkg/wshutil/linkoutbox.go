// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

package wshutil

import (
	"encoding/base64"
	"encoding/json"
	"log"
	"slices"
	"sync"
	"time"

	"github.com/wavetermdev/waveterm/pkg/baseds"
	"github.com/wavetermdev/waveterm/pkg/panichandler"
	"github.com/wavetermdev/waveterm/pkg/wps"
	"github.com/wavetermdev/waveterm/pkg/wshrpc"
)

const (
	// waiting output of one file is joined into events of up to this many bytes
	OutboxMaxEventOutput = 32 * 1024

	// WaitForEventCapacity holds back whoever produces output while a link has more than the high
	// mark waiting, until it is down to the low mark
	OutboxOutputHighMark = 256 * 1024
	OutboxOutputLowMark  = 64 * 1024

	// The most output that waits for a link when nobody holds the producer back. It is what the
	// "term" file keeps, so a client that reads the gap back from the file misses nothing more.
	OutboxMaxOutput = 2 * 1024 * 1024

	// A link that takes nothing for this long no longer holds producers back. Longer than the write
	// timeout of the websocket, which ends a dead connection first.
	DefaultOutboxStallTimeout = 15 * time.Second

	outboxLogThreshold = 1000
)

type outputKey struct {
	routeId  string
	zoneId   string
	fileName string
}

type outboxMsg struct {
	msgBytes      []byte // nil for events that are encoded when they are sent
	ingressLinkId baseds.LinkId
	debugStr      string

	routeId string
	event   *wps.WaveEvent

	// only for append events, data is set as soon as the message has to wait
	appendData *wps.WSFileEventData
	data       []byte
	joined     bool
}

// linkOutbox gets messages to the client of a link, in order and without ever blocking the sender.
// What the client does not take at once waits here. Append events of the same file are joined while
// they wait, because a client gets through a few large events much faster than through many small ones.
type linkOutbox struct {
	lock         sync.Mutex
	linkId       baseds.LinkId
	client       AbstractRpcClient
	doneCh       chan struct{} // closed with the link
	closed       bool
	sending      bool // runSendLoop is active, everything has to go through the queue
	queue        []*outboxMsg
	lastOutput   map[outputKey]*outboxMsg // the queued message that takes more output of a file
	outputBytes  int
	lastProgress time.Time
	stallTimeout time.Duration
	roomCh       chan struct{} // closed when outputBytes is down to the low mark (nil if nobody waits)
	highWater    int
	droppedBytes int
}

func makeLinkOutbox(linkId baseds.LinkId, client AbstractRpcClient) *linkOutbox {
	return &linkOutbox{
		linkId:       linkId,
		client:       client,
		doneCh:       make(chan struct{}),
		lastOutput:   make(map[outputKey]*outboxMsg),
		stallTimeout: DefaultOutboxStallTimeout,
	}
}

func makeEventMsg(routeId string, event wps.WaveEvent) *outboxMsg {
	msg := &outboxMsg{routeId: routeId, event: &event, ingressLinkId: baseds.NoLinkId, debugStr: "eventrecv"}
	if fileData := getFileEventData(msg); fileData != nil && fileData.FileOp == wps.FileOp_Append {
		msg.appendData = fileData
	}
	return msg
}

func getFileEventData(msg *outboxMsg) *wps.WSFileEventData {
	if msg.event == nil || msg.event.Event != wps.Event_BlockFile {
		return nil
	}
	fileData, _ := msg.event.Data.(*wps.WSFileEventData)
	return fileData
}

func (msg *outboxMsg) key() outputKey {
	return outputKey{routeId: msg.routeId, zoneId: msg.appendData.ZoneId, fileName: msg.appendData.FileName}
}

func (msg *outboxMsg) encode() ([]byte, error) {
	if msg.event == nil {
		return msg.msgBytes, nil
	}
	event := *msg.event
	if msg.joined {
		// the original data is shared with the other subscribers of the event
		fileData := *msg.appendData
		fileData.Data64 = base64.StdEncoding.EncodeToString(msg.data)
		event.Data = &fileData
	}
	return json.Marshal(RpcMessage{Command: wshrpc.Command_EventRecv, Route: msg.routeId, Data: event})
}

func (ob *linkOutbox) send(msg *outboxMsg) {
	if ob.queueIfSending(msg) {
		return
	}
	// encoded without the lock, others may have something for this link too
	msgBytes, err := msg.encode()
	if err != nil {
		log.Printf("[router] cannot encode message for linkid=%d: %v\n", ob.linkId, err)
		return
	}
	ob.sendOrQueue(msg, msgBytes)
}

func (ob *linkOutbox) queueIfSending(msg *outboxMsg) bool {
	ob.lock.Lock()
	defer ob.lock.Unlock()
	if ob.closed {
		return true
	}
	if !ob.sending {
		return false
	}
	ob.queue_nolock(msg)
	return true
}

func (ob *linkOutbox) sendOrQueue(msg *outboxMsg, msgBytes []byte) {
	ob.lock.Lock()
	defer ob.lock.Unlock()
	if ob.closed {
		return
	}
	if !ob.sending && ob.client.SendRpcMessage(msgBytes, msg.ingressLinkId, msg.debugStr) {
		return
	}
	ob.queue_nolock(msg)
	if !ob.sending {
		ob.sending = true
		ob.lastProgress = time.Now()
		go ob.runSendLoop()
	}
}

func (ob *linkOutbox) queue_nolock(msg *outboxMsg) {
	if msg.appendData != nil {
		data, err := base64.StdEncoding.DecodeString(msg.appendData.Data64)
		if err != nil {
			log.Printf("[router] bad data in append event for linkid=%d: %v\n", ob.linkId, err)
			return
		}
		if ob.joinOutput_nolock(msg, data) {
			return
		}
		msg.data = data
		ob.lastOutput[msg.key()] = msg
		ob.outputBytes += len(data)
	} else if getFileEventData(msg) != nil {
		// output must not move ahead of a truncate
		clear(ob.lastOutput)
	}
	ob.queue = append(ob.queue, msg)
	ob.limitOutput_nolock()
	ob.highWater = max(ob.highWater, len(ob.queue))
	if len(ob.queue) == outboxLogThreshold {
		log.Printf("[router] backlog for linkid=%d reached %d messages\n", ob.linkId, len(ob.queue))
	}
}

// appends to the message that waits for the same file, returns false if there is none that can take the data
func (ob *linkOutbox) joinOutput_nolock(msg *outboxMsg, data []byte) bool {
	last := ob.lastOutput[msg.key()]
	if last == nil || len(last.data)+len(data) > OutboxMaxEventOutput {
		return false
	}
	if last.appendData.Offset+int64(len(last.data)) != msg.appendData.Offset {
		return false
	}
	last.data = append(last.data, data...)
	last.joined = true
	ob.outputBytes += len(data)
	ob.limitOutput_nolock()
	return true
}

// Drops the oldest output beyond the limit. The newest event of every file stays: its offset tells the
// client that something is missing, and the client reads that back from the file.
func (ob *linkOutbox) limitOutput_nolock() {
	for ob.outputBytes > OutboxMaxOutput {
		idx := slices.IndexFunc(ob.queue, func(msg *outboxMsg) bool {
			return msg.appendData != nil && ob.lastOutput[msg.key()] != msg
		})
		if idx == -1 {
			return
		}
		if ob.droppedBytes == 0 {
			log.Printf("[router] linkid=%d takes no output, dropping the oldest\n", ob.linkId)
		}
		size := len(ob.queue[idx].data)
		ob.outputBytes -= size
		ob.droppedBytes += size
		ob.queue = slices.Delete(ob.queue, idx, idx+1)
	}
}

func (ob *linkOutbox) runSendLoop() {
	defer func() {
		if panichandler.PanicHandler("linkOutbox:runSendLoop", recover()) != nil {
			ob.close()
		}
	}()
	for {
		msg := ob.next()
		if msg == nil {
			return
		}
		msgBytes, err := msg.encode()
		if err != nil {
			log.Printf("[router] cannot encode message for linkid=%d: %v\n", ob.linkId, err)
			continue
		}
		if !ob.client.SendRpcMessageWait(msgBytes, msg.ingressLinkId, ob.doneCh) {
			ob.close()
			return
		}
	}
}

// returns nil when there is nothing left to send, the send loop must end then
func (ob *linkOutbox) next() *outboxMsg {
	ob.lock.Lock()
	defer ob.lock.Unlock()
	ob.lastProgress = time.Now()
	if ob.closed || len(ob.queue) == 0 {
		ob.finish_nolock()
		return nil
	}
	msg := ob.queue[0]
	ob.queue[0] = nil
	ob.queue = ob.queue[1:]
	if msg.appendData != nil {
		if ob.lastOutput[msg.key()] == msg {
			delete(ob.lastOutput, msg.key())
		}
		ob.outputBytes -= len(msg.data)
	}
	if ob.outputBytes <= OutboxOutputLowMark {
		ob.signalRoom_nolock()
	}
	return msg
}

func (ob *linkOutbox) finish_nolock() {
	if ob.highWater >= outboxLogThreshold || ob.droppedBytes > 0 {
		log.Printf("[router] backlog for linkid=%d cleared (highwater mark was %d messages, %d bytes of output dropped)\n", ob.linkId, ob.highWater, ob.droppedBytes)
	}
	ob.sending = false
	ob.queue = nil
	ob.outputBytes = 0
	ob.highWater = 0
	ob.droppedBytes = 0
	clear(ob.lastOutput)
	ob.signalRoom_nolock()
}

func (ob *linkOutbox) signalRoom_nolock() {
	if ob.roomCh != nil {
		close(ob.roomCh)
		ob.roomCh = nil
	}
}

func (ob *linkOutbox) close() {
	ob.lock.Lock()
	defer ob.lock.Unlock()
	if ob.closed {
		return
	}
	ob.closed = true
	close(ob.doneCh)
	ob.finish_nolock()
}

// waitForRoom blocks while too much output waits for the link, but not for a link that takes nothing at all
func (ob *linkOutbox) waitForRoom() {
	for {
		roomCh, stallTime := ob.getRoomCh()
		if roomCh == nil {
			return
		}
		timer := time.NewTimer(stallTime)
		select {
		case <-roomCh:
			timer.Stop()
			return
		case <-timer.C:
		}
	}
}

// returns nil if there is no need to wait, otherwise also the time after which the link counts as stalled
func (ob *linkOutbox) getRoomCh() (chan struct{}, time.Duration) {
	ob.lock.Lock()
	defer ob.lock.Unlock()
	if ob.closed || (ob.roomCh == nil && ob.outputBytes <= OutboxOutputHighMark) {
		return nil, 0
	}
	stallTime := ob.stallTimeout - time.Since(ob.lastProgress)
	if stallTime <= 0 {
		return nil, 0
	}
	if ob.roomCh == nil {
		ob.roomCh = make(chan struct{})
	}
	return ob.roomCh, stallTime
}
