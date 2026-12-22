import { h, type FunctionalComponent } from 'vue'
import { features, type FeatureSlotName } from './registry'

/** Renders what a registered feature puts in this place, with the attributes given here; nothing without one. */
const FeatureSlot: FunctionalComponent<{ name: FeatureSlotName }> = (props, { attrs }) => {
    const component = features.value.map((feature) => feature.slots[props.name]).find((entry) => entry)
    return component ? h(component, attrs) : null
}
FeatureSlot.props = ['name']
FeatureSlot.inheritAttrs = false

export default FeatureSlot
