// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

import { isPreviewWindow } from "@/app/store/windowtype";
import type { WshClient } from "@/app/store/wshclient";
import { RpcApi } from "@/app/store/wshclientapi";
import { isBlank } from "@/util/util";
import { Subject } from "rxjs";

let WpsRpcClient: WshClient;

function setWpsRpcClient(client: WshClient) {
    WpsRpcClient = client;
}

type WaveEventSubject<T extends WaveEventName = WaveEventName> = {
    handler: (event: Extract<WaveEvent, { event: T }>) => void;
    scope?: string;
};

type WaveEventSubjectContainer = {
    handler: (event: WaveEvent) => void;
    scope?: string;
    id: string;
};

type WaveEventSubscription<T extends WaveEventName = WaveEventName> = WaveEventSubject<T> & {
    eventType: T;
};

type WaveEventUnsubscribe = {
    id: string;
    eventType: string;
};

// key is "eventType" or "eventType|oref"
const fileSubjects = new Map<string, SubjectWithRef<WSFileEventData>>();
const waveEventSubjects = new Map<string, WaveEventSubjectContainer[]>();

// Called once event subscriptions are active again after a websocket (re)connect. Events published
// while the connection was down are gone, so a subscriber that needs every event catches up here.
const resubscribedHandlers = new Set<() => void>();

function addResubscribedHandler(handler: () => void): () => void {
    resubscribedHandlers.add(handler);
    return () => resubscribedHandlers.delete(handler);
}

async function wpsReconnectHandler() {
    const eventTypes = [...waveEventSubjects.keys()];
    await Promise.allSettled(eventTypes.map((eventType) => updateWaveEventSub(eventType, true)));
    for (const handler of resubscribedHandlers) {
        handler();
    }
}

async function updateWaveEventSub(eventType: string, waitForResponse: boolean = false) {
    if (isPreviewWindow()) {
        return;
    }
    const subjects = waveEventSubjects.get(eventType);
    if (subjects == null) {
        RpcApi.EventUnsubCommand(WpsRpcClient, eventType, { noresponse: true });
        return;
    }
    const subreq: SubscriptionRequest = { event: eventType, scopes: [], allscopes: false };
    for (const scont of subjects) {
        if (isBlank(scont.scope)) {
            subreq.allscopes = true;
            subreq.scopes = [];
            break;
        }
        subreq.scopes.push(scont.scope);
    }
    await RpcApi.EventSubCommand(WpsRpcClient, subreq, { noresponse: !waitForResponse });
}

function waveEventSubscribeSingle<T extends WaveEventName>(subscription: WaveEventSubscription<T>): () => void {
    // console.log("waveEventSubscribeSingle", subscription);
    if (subscription.handler == null) {
        return () => {};
    }
    const id: string = crypto.randomUUID();
    let subjects = waveEventSubjects.get(subscription.eventType);
    if (subjects == null) {
        subjects = [];
        waveEventSubjects.set(subscription.eventType, subjects);
    }
    const subcont: WaveEventSubjectContainer = {
        id,
        handler: subscription.handler as (event: WaveEvent) => void,
        scope: subscription.scope,
    };
    subjects.push(subcont);
    updateWaveEventSub(subscription.eventType);
    return () => waveEventUnsubscribe({ id, eventType: subscription.eventType });
}

function waveEventUnsubscribe(...unsubscribes: WaveEventUnsubscribe[]) {
    const eventTypeSet = new Set<string>();
    for (const unsubscribe of unsubscribes) {
        const subjects = waveEventSubjects.get(unsubscribe.eventType);
        if (subjects == null) {
            return;
        }
        const idx = subjects.findIndex((s) => s.id === unsubscribe.id);
        if (idx === -1) {
            return;
        }
        subjects.splice(idx, 1);
        if (subjects.length === 0) {
            waveEventSubjects.delete(unsubscribe.eventType);
        }
        eventTypeSet.add(unsubscribe.eventType);
    }

    for (const eventType of eventTypeSet) {
        updateWaveEventSub(eventType);
    }
}

// Changes of a block's file. The server only sends the events of blocks that have a subject here: a tab
// that got the output of every other tab's terminals would have to parse all of it.
function getFileSubject(zoneId: string, fileName: string): SubjectWithRef<WSFileEventData> {
    const subjectKey = zoneId + "|" + fileName;
    let subject = fileSubjects.get(subjectKey);
    if (subject == null) {
        subject = new Subject<any>() as any;
        subject.refCount = 0;
        const unsubscribe = waveEventSubscribeSingle({
            eventType: "blockfile",
            scope: "block:" + zoneId,
            handler: (event) => {
                if (event.data.zoneid == zoneId && event.data.filename == fileName) {
                    subject.next(event.data);
                }
            },
        });
        subject.release = () => {
            subject.refCount--;
            if (subject.refCount === 0) {
                unsubscribe();
                subject.complete();
                fileSubjects.delete(subjectKey);
            }
        };
        fileSubjects.set(subjectKey, subject);
    }
    subject.refCount++;
    return subject;
}

// Resolves once the server sends the events of all current file subjects. A file that is read before that
// can miss output that nothing reports later.
async function waitForFileSubjects(): Promise<void> {
    await updateWaveEventSub("blockfile", true);
}

function handleWaveEvent(event: WaveEvent) {
    // console.log("handleWaveEvent", event);
    const subjects = waveEventSubjects.get(event.event);
    if (subjects == null) {
        return;
    }
    for (const scont of subjects) {
        if (isBlank(scont.scope)) {
            scont.handler(event);
            continue;
        }
        if (event.scopes == null) {
            continue;
        }
        if (event.scopes.includes(scont.scope)) {
            scont.handler(event);
        }
    }
}

export {
    addResubscribedHandler,
    getFileSubject,
    handleWaveEvent,
    setWpsRpcClient,
    waitForFileSubjects,
    waveEventSubscribeSingle,
    waveEventUnsubscribe,
    wpsReconnectHandler,
};
