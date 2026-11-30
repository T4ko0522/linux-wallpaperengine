#pragma once

#include "../Builders/ColorBuilder.h"
#include "../Utils/TypeCaster.h"
#include "DynamicValue.h"
#include "WallpaperEngine/Logging/Log.h"

#include <algorithm>
#include <cstdint>
#include <iterator>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <variant>
#include <vector>

namespace WallpaperEngine::Data::Model {
using namespace WallpaperEngine::Data::Utils;
using namespace WallpaperEngine::Data::Builders;

struct PropertyData {
    std::string name;
    std::string text;
};

struct SliderData {
    float min;
    float max;
    float step;
};

struct ComboValue {
    std::string key;
    std::variant<std::string, int64_t, uint64_t, double> value;
};

struct ComboOption {
    ComboValue selection;
    std::string label;
};

class Property : public DynamicValue, public TypeCaster, public PropertyData {
public:
    explicit Property (PropertyData data) : DynamicValue (), TypeCaster (), PropertyData (std::move (data)) { }

    using DynamicValue::update;
    virtual void update (const std::string& value, UpdateSource source) = 0;
    [[nodiscard]] virtual std::string dump () const = 0;
};

class PropertySlider final : public Property, SliderData {
public:
    PropertySlider (PropertyData data, SliderData sliderData, const float value) :
	Property (std::move (data)), SliderData (sliderData) {
	this->Property::update (value, UpdateSource::Initialization);
    }

    using Property::update;
    void update (const std::string& value, UpdateSource source) override { this->update (std::stof (value), source); }

    [[nodiscard]] std::string dump () const override {
	std::stringstream ss;

	ss << this->name << " - slider" << std::endl
	   << "\tText: " << this->text << std::endl
	   << "\tMin: " << this->min << std::endl
	   << "\tMax: " << this->max << std::endl
	   << "\tStep: " << this->step << std::endl
	   << "\tValue: " << this->toString () << std::endl;

	return ss.str ();
    }
};

class PropertyBoolean final : public Property {
public:
    explicit PropertyBoolean (PropertyData data, const bool value) : Property (std::move (data)) {
	this->Property::update (value, UpdateSource::Initialization);
    }

    using Property::update;
    void update (const std::string& value, UpdateSource source) override {
	this->update (value == "true" || value == "1", source);
    }

    [[nodiscard]] std::string dump () const override {
	std::stringstream ss;

	ss << this->name << " - boolean" << std::endl
	   << "\tText: " << this->text << std::endl
	   << "\tValue: " << this->toString () << std::endl;

	return ss.str ();
    }
};

class PropertyColor final : public Property {
public:
    explicit PropertyColor (PropertyData data, const Color& value) : Property (std::move (data)) {
	this->Property::update (value, UpdateSource::Initialization);
    }

    explicit PropertyColor (PropertyData data, const std::string& value) : Property (std::move (data)) {
	this->PropertyColor::update (value, UpdateSource::Initialization);
    }

    using Property::update;
    void update (const std::string& value, UpdateSource source) override {
	this->update (ColorBuilder::parseProperty (value), source);
    }

    [[nodiscard]] std::string dump () const override {
	std::stringstream ss;

	ss << this->name << " - color" << std::endl
	   << "\tText: " << this->text << std::endl
	   << "\tValue: " << this->toString () << std::endl;

	return ss.str ();
    }
};

class PropertyCombo final : public Property {
public:
    PropertyCombo (PropertyData data, std::vector<ComboOption> options, const ComboValue& value) :
	Property (std::move (data)), m_options (std::move (options)) {
	const bool isString = std::holds_alternative<std::string> (value.value);
	const auto option = std::find_if (this->m_options.cbegin (), this->m_options.cend (), [&] (const auto& option) {
	    return option.selection.key == value.key
		&& std::holds_alternative<std::string> (option.selection.value) == isString;
	});
	if (option != this->m_options.cend ()) {
	    this->select (option, UpdateSource::Initialization);
	} else {
	    this->PropertyCombo::update (value.key, UpdateSource::Initialization);
	}
    }

    using Property::update;
    void update (const std::string& key, UpdateSource source) override {
	if (!this->tryUpdate (key, source)) {
	    sLog.error ("Combo value not found in combo options: ", key);
	}
    }

    [[nodiscard]] bool tryUpdate (std::string_view key, UpdateSource source) {
	const auto option = findOption (key);
	if (option == this->m_options.cend ()) {
	    return false;
	}
	this->select (option, source);
	return true;
    }

    [[nodiscard]] bool accepts (std::string_view key) const { return findOption (key) != m_options.cend (); }

    [[nodiscard]] const ComboOption* getSelectedOption () const {
	return this->m_selectedOption ? &this->m_options[*this->m_selectedOption] : nullptr;
    }

    [[nodiscard]] std::string dump () const override {
	std::stringstream ss;

	ss << this->name << " - combo" << std::endl
	   << "\tText: " << this->text << std::endl
	   << "\tValue: " << this->toString () << std::endl
	   << "Values: " << std::endl;

	for (const auto& option : this->m_options) {
	    ss << "\t\t" << option.selection.key << " = " << option.label << std::endl;
	}

	return ss.str ();
    }

private:
    [[nodiscard]] std::vector<ComboOption>::const_iterator findOption (std::string_view key) const {
	return std::find_if (m_options.cbegin (), m_options.cend (), [&] (const auto& option) {
	    return option.selection.key == key;
	});
    }

    void select (std::vector<ComboOption>::const_iterator option, UpdateSource source) {
	this->m_selectedOption = std::distance (this->m_options.cbegin (), option);
	this->DynamicValue::update (option->selection.key, source);
    }

    std::vector<ComboOption> m_options;
    std::optional<std::size_t> m_selectedOption;
};

class PropertyText final : public Property {
public:
    explicit PropertyText (PropertyData data) : Property (std::move (data)) { }

    using Property::update;
    void update (const std::string& value, UpdateSource source) override { this->DynamicValue::update (value, source); }

    [[nodiscard]] std::string toString () const override { return this->text; }

    [[nodiscard]] std::string dump () const override {
	std::stringstream ss;

	ss << this->name << " - text" << std::endl
	   << "\tText: " << this->text << std::endl
	   << "\tValue: " << this->toString () << std::endl;

	return ss.str ();
    }
};

class PropertySceneTexture final : public Property {
public:
    explicit PropertySceneTexture (PropertyData data, const std::string& value) : Property (std::move (data)) {
	this->PropertySceneTexture::update (value, UpdateSource::Initialization);
    }

    void update (const std::string& value, UpdateSource source) override { this->DynamicValue::update (value, source); }

    [[nodiscard]] std::string dump () const override {
	std::stringstream ss;

	ss << this->name << " - scene texture" << std::endl
	   << "\tText: " << this->text << std::endl
	   << "\tValue: " << this->m_value << std::endl;

	return ss.str ();
    }

private:
    std::string m_value;
};

class PropertyFile final : public Property {
public:
    explicit PropertyFile (PropertyData data, const std::string& value) : Property (std::move (data)) {
	this->PropertyFile::update (value, UpdateSource::Initialization);
    }

    void update (const std::string& value, UpdateSource source) override { this->DynamicValue::update (value, source); }

    [[nodiscard]] std::string dump () const override {
	std::stringstream ss;

	ss << this->name << " - file" << std::endl
	   << "\tText: " << this->text << std::endl
	   << "\tValue: " << this->m_value << std::endl;

	return ss.str ();
    }

private:
    std::string m_value;
};

class PropertyTextInput final : public Property {
public:
    explicit PropertyTextInput (PropertyData data, const std::string& value) : Property (std::move (data)) {
	this->PropertyTextInput::update (value, UpdateSource::Initialization);
    }

    void update (const std::string& value, UpdateSource source) override { this->DynamicValue::update (value, source); }

    [[nodiscard]] std::string dump () const override {
	std::stringstream ss;

	ss << this->name << " - textinput" << std::endl
	   << "\tText: " << this->text << std::endl
	   << "\tValue: " << this->m_value << std::endl;

	return ss.str ();
    }

private:
    std::string m_value;
};
}
