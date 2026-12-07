#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Defines the structured OpenMFE and service specification dataclasses (ProtocolSpec,
DependencySpec, HealthSpec, CanvasSpec, ServiceSpec) with bidirectional JSON dict
serialization for Python microservices.

DATA FLOW:
1. Input: Keyword attributes or JSON dicts representing service discovery metadata.
2. Logic: Validates/coerces typed fields and converts snake_case attributes to camelCase wire dicts.
3. Output: Dataclass instances and JSON-serializable registration payloads for web-interface.

KEY PARAMETERS:
- ServiceSpec: Top-level self-describing OpenMFE service registration envelope.
- HealthSpec / CanvasSpec / ProtocolSpec / DependencySpec: Typed nested metadata blocks.
"""

from dataclasses import dataclass as dcDataclass, field as dcField
from typing import Any as typeAny, Dict as typeDict, List as typeList, Optional as typeOptional

from microservice_toolbox.contracts import ExchangeContract


# -----------------------------------------------------------------------------------------------
@dcDataclass
class ProtocolSpec:
    type: str
    port: int
    framing: str
    description: str

    def to_dict(self) -> typeDict[str, typeAny]:
        return {
            "type": self.type,
            "port": self.port,
            "framing": self.framing,
            "description": self.description,
        }

    toDict = to_dict

    @classmethod
    def from_dict(cls, data: typeDict[str, typeAny]) -> "ProtocolSpec":
        return cls(
            type=str(data.get("type", "")),
            port=int(data.get("port") or 0),
            framing=str(data.get("framing", "")),
            description=str(data.get("description", "")),
        )

    fromDict = from_dict


# -----------------------------------------------------------------------------------------------
@dcDataclass
class DependencySpec:
    target: str = ""
    proto: str = ""
    label: str = ""
    exchange_id: str = ""
    description: str = ""

    def to_dict(self) -> typeDict[str, typeAny]:
        d = {
            "target": self.target,
            "proto": self.proto,
            "label": self.label,
        }
        if self.exchange_id:
            d["exchangeId"] = self.exchange_id
        if self.description:
            d["description"] = self.description
        return d

    toDict = to_dict

    @classmethod
    def from_dict(cls, data: typeDict[str, typeAny]) -> "DependencySpec":
        return cls(
            target=str(data.get("target", "")),
            proto=str(data.get("proto", "")),
            label=str(data.get("label", "")),
            exchange_id=str(data.get("exchangeId") or data.get("exchange_id") or ""),
            description=str(data.get("description", "")),
        )

    fromDict = from_dict


# -----------------------------------------------------------------------------------------------
@dcDataclass
class HealthSpec:
    type: str = "tcp"
    port: int = 0
    path: str = ""
    timeout_ms: int = 350

    def to_dict(self) -> typeDict[str, typeAny]:
        d: typeDict[str, typeAny] = {
            "type": self.type,
            "timeoutMs": self.timeout_ms,
        }
        if self.port > 0:
            d["port"] = self.port
        if self.path:
            d["path"] = self.path
        return d

    toDict = to_dict

    @classmethod
    def from_dict(cls, data: typeDict[str, typeAny]) -> "HealthSpec":
        return cls(
            type=str(data.get("type") or "tcp"),
            port=int(data.get("port") or 0),
            path=str(data.get("path", "")),
            timeout_ms=int(data.get("timeoutMs") or data.get("timeout_ms") or 350),
        )

    fromDict = from_dict


# -----------------------------------------------------------------------------------------------
@dcDataclass
class CanvasSpec:
    icon: str = ""
    color: str = ""
    preferred_slot: str = ""
    preferred_x: float = 0.0
    preferred_y: float = 0.0
    particle_proto: typeList[str] = dcField(default_factory=list)

    def to_dict(self) -> typeDict[str, typeAny]:
        d: typeDict[str, typeAny] = {}
        if self.icon:
            d["icon"] = self.icon
        if self.color:
            d["color"] = self.color
        if self.preferred_slot:
            d["preferredSlot"] = self.preferred_slot
        if self.preferred_x > 0:
            d["preferredX"] = self.preferred_x
        if self.preferred_y > 0:
            d["preferredY"] = self.preferred_y
        if self.particle_proto:
            d["particleProto"] = self.particle_proto
        return d

    toDict = to_dict

    @classmethod
    def from_dict(cls, data: typeDict[str, typeAny]) -> "CanvasSpec":
        return cls(
            icon=str(data.get("icon", "")),
            color=str(data.get("color", "")),
            preferred_slot=str(data.get("preferredSlot") or data.get("preferred_slot") or ""),
            preferred_x=float(data.get("preferredX") or data.get("preferred_x") or 0.0),
            preferred_y=float(data.get("preferredY") or data.get("preferred_y") or 0.0),
            particle_proto=list(data.get("particleProto") or data.get("particle_proto") or []),
        )

    fromDict = from_dict


# -----------------------------------------------------------------------------------------------
@dcDataclass
class ServiceSpec:
    name: str = ""
    tag: str = ""
    url: str = ""
    nav_title: str = ""
    layer: str = ""
    category: str = ""
    priority: int = 100
    icon: str = "fa-cubes"
    color: str = ""
    requires_auth: bool = False
    capability: str = ""
    brain_id: typeOptional[str] = None
    description: str = ""
    protocol: str = ""
    framing: str = ""
    doc_link: str = ""
    nav_route: str = ""
    health: typeOptional[HealthSpec] = None
    canvas: typeOptional[CanvasSpec] = None
    dependencies: typeList[DependencySpec] = dcField(default_factory=list)
    protocols: typeList[ProtocolSpec] = dcField(default_factory=list)
    contracts: typeList[ExchangeContract] = dcField(default_factory=list)
    flow_diagram: typeList[str] = dcField(default_factory=list)
    data_structure: typeDict[str, typeAny] = dcField(default_factory=dict)
    sdk_lang: str = "language-python"
    source_code: str = ""

    def to_dict(self) -> typeDict[str, typeAny]:
        d: typeDict[str, typeAny] = {
            "name": self.name,
            "tag": self.tag,
            "url": self.url,
            "navTitle": self.nav_title or self.name,
            "layer": self.layer,
            "category": self.category,
            "priority": self.priority,
            "icon": self.icon,
            "requiresAuth": self.requires_auth,
            "capability": self.capability,
            "desc": self.description,
            "protocol": self.protocol,
            "framing": self.framing,
            "docLink": self.doc_link,
            "flowDiagram": self.flow_diagram,
            "dataStructure": self.data_structure,
            "sdkLang": self.sdk_lang,
            "sourceCode": self.source_code,
        }
        if self.color:
            d["color"] = self.color
        if self.brain_id:
            d["brain_id"] = self.brain_id
        if self.nav_route:
            d["navRoute"] = self.nav_route
        if self.health is not None:
            d["health"] = self.health.to_dict() if hasattr(self.health, "to_dict") else self.health
        if self.canvas is not None:
            d["canvas"] = self.canvas.to_dict() if hasattr(self.canvas, "to_dict") else self.canvas
        if self.dependencies:
            d["dependencies"] = [
                dep.to_dict() if hasattr(dep, "to_dict") else dep for dep in self.dependencies
            ]
        if self.protocols:
            d["protocols"] = [
                p.to_dict() if hasattr(p, "to_dict") else p for p in self.protocols
            ]
        if self.contracts:
            d["contracts"] = [
                c.to_dict() if hasattr(c, "to_dict") else c for c in self.contracts
            ]
        return d

    toDict = to_dict

    @classmethod
    def from_dict(cls, data: typeDict[str, typeAny]) -> "ServiceSpec":
        raw_health = data.get("health")
        raw_canvas = data.get("canvas")
        raw_brain_id = data.get("brain_id") or data.get("brainId")
        return cls(
            name=str(data.get("name", "")),
            tag=str(data.get("tag", "")),
            url=str(data.get("url", "")),
            nav_title=str(data.get("navTitle") or data.get("nav_title") or ""),
            layer=str(data.get("layer", "")),
            category=str(data.get("category", "")),
            priority=int(data.get("priority", 100)),
            icon=str(data.get("icon") or "fa-cubes"),
            color=str(data.get("color", "")),
            requires_auth=bool(data.get("requiresAuth", data.get("requires_auth", False))),
            capability=str(data.get("capability", "")),
            brain_id=str(raw_brain_id).strip() if raw_brain_id and str(raw_brain_id).strip() else None,
            description=str(data.get("desc") or data.get("description") or ""),
            protocol=str(data.get("protocol", "")),
            framing=str(data.get("framing", "")),
            doc_link=str(data.get("docLink") or data.get("doc_link") or ""),
            nav_route=str(data.get("navRoute") or data.get("nav_route") or ""),
            health=raw_health if isinstance(raw_health, HealthSpec) else (HealthSpec.from_dict(raw_health) if isinstance(raw_health, dict) else None),
            canvas=raw_canvas if isinstance(raw_canvas, CanvasSpec) else (CanvasSpec.from_dict(raw_canvas) if isinstance(raw_canvas, dict) else None),
            dependencies=[d if isinstance(d, DependencySpec) else DependencySpec.from_dict(d) for d in (data.get("dependencies") or [])],
            protocols=[p if isinstance(p, ProtocolSpec) else ProtocolSpec.from_dict(p) for p in (data.get("protocols") or [])],
            contracts=[c if isinstance(c, ExchangeContract) else ExchangeContract.from_dict(c) for c in (data.get("contracts") or [])],
            flow_diagram=list(data.get("flowDiagram") or data.get("flow_diagram") or []),
            data_structure=dict(data.get("dataStructure") or data.get("data_structure") or {}),
            sdk_lang=str(data.get("sdkLang") or data.get("sdk_lang") or "language-python"),
            source_code=str(data.get("sourceCode") or data.get("source_code") or ""),
        )

    fromDict = from_dict
